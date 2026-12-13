// Reviewed display data only. This module must not participate in routing or authorization.
import catalog from "./generated/agent-client-compatibility.json";
import type { ShareMarketAppCapability, ShareView, ShareProviderModelPolicy } from "./types";
import type { CoreShareApp } from "./share-app";
import presentation from "./generated/provider-presentation.json";

export type ClientCompatibilityStatus = "supported" | "partial" | "known_issue" | "unsupported";
export type ClientVerificationLevel = "fixture_verified" | "replay_verified" | "controlled_verified" | "live_verified";
export const PROTOCOLS = { messages: "Messages", responses: "Responses", chat: "Chat Completions", generateContent: "GenerateContent" };
type Protocol = keyof typeof PROTOCOLS;
export type CompatibilityApp = {
  app: string;
  familyId?: string | null;
  providerType?: string | null;
  profileId?: string;
  site?: string;
  clientBuild?: string;
  blocked?: "closed" | "disabled" | "unbound" | "unavailable";
  restriction?: "fixed" | "allowlist" | "denylist";
};
export type Review = {
  familyId: string;
  app: string;
  profileId?: string;
  site?: string;
  minClientVersion?: string;
  protocol: Protocol;
  client: string;
  clientVersion: string;
  status: ClientCompatibilityStatus;
  verificationLevel: ClientVerificationLevel;
  verifiedAt: string;
  capabilities: string[];
  publicLimitations: { en: string; zh: string };
};
export type VerifiedClient = Review & {
  displayName: string;
  history: Review[];
};

const FAMILIES = new Map(catalog.families.map((family) => [family.key, family]));
const reviews = catalog.entries as readonly Review[];

export function clientName(key: string) {
  return FAMILIES.get(key)?.displayName ?? key;
}

export function isUsableClientStatus(status: ClientCompatibilityStatus) {
  return status === "supported" || status === "partial";
}

export function compatibilityDue(date: string, now = Date.now()) {
  return Math.floor(now / 86400000) - Date.parse(date + "T00:00:00Z") / 86400000 > 60;
}

function modelRestriction(policy?: ShareProviderModelPolicy) {
  if (policy?.mode === "single") return "fixed";
  const filter = policy?.requestFilter;
  return filter && (filter.mode === "allowlist" || filter.models.length) ? filter.mode : undefined;
}

/** Never infer identity from a sibling surface, the primary App, a brand or a provider name. */
export function shareCompatibilityApp(share: ShareView, app: CoreShareApp, enabled: boolean, providerDisabled: boolean): CompatibilityApp {
  const legacyId = !Object.keys(share.bindings ?? {}).length && share.appType === app ? share.providerId : undefined;
  const id = (share.bindings?.[app] ?? legacyId)?.trim();
  const providers = share.appProviders?.[app] ?? [];
  const matches = providers.filter((p) => p.id === id);
  const provider = matches[0];
  const runtime = share.appRuntimes?.[app] ?? (id && share.appType === app && share.providerId === id ? share.upstreamProvider : undefined);
  const identity = provider?.providerIdentity;
  const familyId = identity?.familyId;
  const families = presentation.families as Record<string, { category: string }>;
  if (
    !id ||
    (providers.length && matches.length !== 1) ||
    (provider?.app && provider.app !== app) ||
    (runtime?.app && runtime.app !== app) ||
    (provider?.providerType && runtime?.providerType && provider.providerType !== runtime.providerType) ||
    (identity &&
      (identity.schemaVersion !== 1 ||
        !familyId ||
        !Object.hasOwn(families, familyId) ||
        families[familyId].category !== identity.category))
  ) {
    return { app, blocked: "unbound" };
  }
  return {
    app,
    familyId,
    providerType: provider?.providerType ?? runtime?.providerType,
    blocked: !enabled ? "closed" : providerDisabled || provider?.enabled === false ? "disabled" : undefined,
    restriction: modelRestriction(provider?.modelPolicy ?? runtime?.modelPolicy),
  };
}

export function marketCompatibilityApp(service: ShareMarketAppCapability): CompatibilityApp {
  const filter = service.requestFilter;
  const identity = service.agentCompatibility ?? { providerType: service.providerType };
  return {
    app: service.app,
    familyId: identity.familyId,
    providerType: identity.providerType,
    blocked: service.available === false || service.healthState === "unavailable" ? "unavailable" : undefined,
    restriction:
      service.modelMode === "fixed"
        ? "fixed"
        : filter && (filter.mode === "allowlist" || filter.models.length)
          ? filter.mode
          : service.legacyBlockedModels?.length
            ? "denylist"
            : undefined,
  };
}

function minimumMet(actual: string | undefined, minimum: string) {
  if (!actual || !/^\d+\.\d+\.\d+$/.test(actual)) return false;
  const parts = actual.split(".").map(Number);
  for (const [i, required] of minimum.split(".").map(Number).entries()) {
    if (parts[i] !== required) return parts[i] > required;
  }
  return true;
}

export function compatibilityFor(input: CompatibilityApp, records = reviews) {
  const providerType = input.providerType?.trim();
  const matches = catalog.surfaces.filter(
    (s) => s.app === input.app && (input.familyId ? s.familyId === input.familyId : providerType && s.providerType === providerType),
  );
  const surface = matches.length === 1 ? matches[0] : undefined;
  const known =
    !!surface && (!providerType || providerType === surface.providerType) && (!input.profileId || input.profileId === surface.profileId);
  const current = new Map<string, VerifiedClient>();
  const conditional: Review[] = [];
  // The release export orders scoped evidence before general evidence, then
  // newest first. Keep every previous verdict available in the detail.
  if (known)
    for (const record of records) {
      if (record.app !== input.app || record.familyId !== surface.familyId || (record.profileId && record.profileId !== surface.profileId))
        continue;
      const family = FAMILIES.get(record.client);
      if (!family) continue;
      if (
        (record.site && record.site !== input.site) ||
        (record.minClientVersion && !minimumMet(input.clientBuild, record.minClientVersion))
      ) {
        conditional.push(record);
        continue;
      }
      const key = record.client + ":" + record.protocol;
      const previous = current.get(key);
      if (previous) previous.history.push(record);
      else current.set(key, { ...record, displayName: family.displayName, history: [] });
    }
  const candidates = known
    ? catalog.families.flatMap((family) => {
        const protocols = (family.protocols as Protocol[]).filter(
          (p) => catalog.protocols[p] === input.app && !current.has(family.key + ":" + p),
        );
        return protocols.length ? [{ ...family, protocols }] : [];
      })
    : [];
  return { known, clients: [...current.values()], candidates, conditional };
}

/** Combine matching protocol rows only within one interface. Differences
 * in version, scope, evidence, limitations or previous verdicts stay visible. */
export function groupReviews<T extends Review>(rows: readonly T[]) {
  const groups = new Map<string, { entry: T; protocols: Protocol[] }>();
  for (const entry of rows) {
    const { protocol, ...evidence } = entry;
    const key = JSON.stringify(evidence);
    const group = groups.get(key);
    if (group) group.protocols.push(protocol);
    else groups.set(key, { entry, protocols: [protocol] });
  }
  return [...groups.values()].sort((a, b) => clientOrder(a.entry.client) - clientOrder(b.entry.client));
}

function clientOrder(key: string) {
  return catalog.families.findIndex((family) => family.key === key);
}

export function verifiedClientsFor(app: CompatibilityApp) {
  return compatibilityFor(app).clients;
}

/** The compact row counts clients once. A mixed verdict must not read as full support. */
export function usableClientsForShare(apps: readonly CompatibilityApp[]) {
  return summarizeClients(apps.filter((app) => !app.blocked).flatMap(verifiedClientsFor));
}

export function summarizeClients(reviewed: readonly VerifiedClient[]) {
  const merged = new Map<string, VerifiedClient>();
  for (const entry of reviewed) {
    if (!isUsableClientStatus(entry.status)) continue;
    const previous = merged.get(entry.client);
    if (!previous || previous.verificationLevel === "fixture_verified") merged.set(entry.client, entry);
  }
  return [...merged.values()]
    .sort((a, b) => clientOrder(a.client) - clientOrder(b.client))
    .map((client) =>
      reviewed.some((entry) => entry.client === client.client && entry.status !== "supported")
        ? { ...client, status: "partial" as const }
        : client,
    );
}

/**
 * `WorkBuddy 5.11.3` for a client the seller's Server reported on a request
 * log, or null when none was reported. Unknown keys (a newer Server) are shown
 * as sent; the Router already dropped malformed values on ingest.
 */
export function reportedClientLabel(family?: string | null, version?: string | null): string | null {
  const key = family?.trim();
  if (!key) return null;
  const name = key === "other" ? null : (FAMILIES.get(key)?.displayName ?? key);
  if (!name) return null;
  return version?.trim() ? `${name} ${version.trim()}` : name;
}

/** Router Agent key for a reported client family, for its logo. */
export function reportedClientAgentKey(family?: string | null): string | null {
  return (family && FAMILIES.get(family)?.agentKey) || null;
}
