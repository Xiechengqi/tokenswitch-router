// Agent clients the Server has reviewed against each Provider type, exported
// by the Server's `scripts/generate-agent-client-compatibility.mjs`. Pure data,
// no React: runs under `tsx --test`. Display only; it never gates a rental.
import catalog from "./generated/agent-client-compatibility.json";

export type ClientCompatibilityStatus = "supported" | "partial" | "known_issue" | "unsupported";
export type ClientVerificationLevel =
  | "fixture_verified"
  | "replay_verified"
  | "controlled_verified"
  | "live_verified";

export type VerifiedClient = {
  client: string;
  displayName: string;
  /** Router Agent key when the Router also detects this client, for its logo. */
  agentKey: string | null;
  clientVersion: string;
  status: ClientCompatibilityStatus;
  verificationLevel: ClientVerificationLevel;
  verifiedAt?: string;
};

type CatalogEntry = {
  providerType: string;
  app: string;
  client: string;
  clientVersion: string;
  status: string;
  verificationLevel: string;
  verifiedAt?: string;
};

const FAMILIES = new Map(catalog.families.map((family) => [family.key, family]));
const ENTRIES = catalog.entries as readonly CatalogEntry[];
const STATUSES: ReadonlySet<string> = new Set(["supported", "partial", "known_issue", "unsupported"]);
const LEVELS: ReadonlySet<string> = new Set(["fixture_verified", "replay_verified", "controlled_verified", "live_verified"]);

/** Statuses a buyer can rely on; the others are shown only in the full detail. */
export function isUsableClientStatus(status: ClientCompatibilityStatus) {
  return status === "supported" || status === "partial";
}

/**
 * Reviewed clients for one App of a Share, keeping the most recently verified entry per client.
 * Missing or unknown Provider types (an older Server, a custom Provider) give
 * an empty list rather than a guess.
 */
export function verifiedClientsFor(app: { app: string; providerType?: string | null }): VerifiedClient[] {
  const providerType = app.providerType?.trim();
  if (!providerType) return [];
  const latest = new Map<string, VerifiedClient>();
  for (const entry of ENTRIES) {
    if (entry.providerType !== providerType || entry.app !== app.app) continue;
    const family = FAMILIES.get(entry.client);
    if (!family || !STATUSES.has(entry.status) || !LEVELS.has(entry.verificationLevel)) continue;
    const client: VerifiedClient = {
      client: entry.client,
      displayName: family.displayName,
      agentKey: family.agentKey ?? null,
      clientVersion: entry.clientVersion,
      status: entry.status as ClientCompatibilityStatus,
      verificationLevel: entry.verificationLevel as ClientVerificationLevel,
      ...(entry.verifiedAt ? { verifiedAt: entry.verifiedAt } : {}),
    };
    const current = latest.get(entry.client);
    if (!current || (client.verifiedAt ?? "") > (current.verifiedAt ?? "")) latest.set(entry.client, client);
  }
  return [...latest.values()];
}

/**
 * Usable clients across every App of a Share, one per client, for the compact
 * card line. The App is dropped because the card already lists the Apps.
 */
export function usableClientsForShare(apps: readonly { app: string; providerType?: string | null }[]): VerifiedClient[] {
  const merged = new Map<string, VerifiedClient>();
  for (const app of apps) {
    for (const client of verifiedClientsFor(app)) {
      if (!isUsableClientStatus(client.status)) continue;
      const current = merged.get(client.client);
      if (!current || (client.status === "supported" && current.status !== "supported")) merged.set(client.client, client);
    }
  }
  return [...merged.values()];
}

/**
 * `WorkBuddy 5.11.3` for a client the seller's Server reported on a request
 * log, or null when none was reported. Unknown keys (a newer Server) are shown
 * as sent; the Router already dropped malformed values on ingest.
 */
export function reportedClientLabel(family?: string | null, version?: string | null): string | null {
  const key = family?.trim();
  if (!key) return null;
  const name = key === "other" ? null : FAMILIES.get(key)?.displayName ?? key;
  if (!name) return null;
  return version?.trim() ? `${name} ${version.trim()}` : name;
}

/** Router Agent key for a reported client family, for its logo. */
export function reportedClientAgentKey(family?: string | null): string | null {
  return (family && FAMILIES.get(family)?.agentKey) || null;
}
