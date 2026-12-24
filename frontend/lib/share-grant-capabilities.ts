import { OPERATION_LABELS, SHARE_OPERATIONS, type CapabilityConsent, type ShareOperation } from "@/lib/share-capabilities";
import type { ShareSettingsPatch, ShareUserGrantMap } from "@/lib/types";

export type CodexBilling = {
  app: string;
  binding: string;
  status: "ready" | "upgrade" | "container" | "price" | "verification";
  routes: string[];
  boundedDefaults?: boolean;
  storeScope?: string;
  imagePrices?: {
    surface: "images" | "images-bridge" | "http" | "ws";
    model: string;
    variant: string;
    status: "price" | "verification" | "ready";
  }[];
};
function validCodexBilling(rows: CodexBilling[] | undefined) {
  return rows === undefined || Array.isArray(rows) && rows.length <= 3 && rows.every(row =>
    row && typeof row.app === "string" && typeof row.binding === "string" && /^[a-f0-9]{64}$/.test(row.binding)
    && ["ready", "upgrade", "container", "price", "verification"].includes(row.status)
    && (row.boundedDefaults === undefined || typeof row.boundedDefaults === "boolean")
    && (row.storeScope === undefined || typeof row.storeScope === "string" && /^[a-f0-9]{32}$/.test(row.storeScope))
    && (row.imagePrices === undefined || Array.isArray(row.imagePrices) && row.imagePrices.length <= 16 && row.imagePrices.every(item =>
      item && ["images", "images-bridge", "http", "ws"].includes(item.surface)
      && typeof item.model === "string" && item.model.length <= 256
      && ["1024x1024/medium","high/plain","high/mask","low/plain","low/mask"].includes(item.variant)
      && ["ready","price","verification"].includes(item.status)))
    && Array.isArray(row.routes) && row.routes.length <= 32 && row.routes.every(route => typeof route === "string"));
}

export type GrantCapabilityEdit = { operations: ShareOperation[]; reconfirm?: ShareOperation[]; expectedRevision: number };
export type GrantCapabilityRow = { operation: ShareOperation; available: boolean; selected: boolean; needsReconfirm: boolean; usdAvailable?: boolean; codexBilling?: CodexBilling[] };
export type GrantCapabilityPreview = {
  displayVersion: 3; shareId: string; configRevision: number; ready: boolean; unavailable: boolean; subject?: string;
  rows: GrantCapabilityRow[];
  requiredAcknowledgements?: { condition: string; scope: string; operation: ShareOperation }[];
  previewCredential?: string; expiresAt?: number;
};
export type GrantCapabilityRequest = (shareId: string, input: GrantCapabilityInput, signal?: AbortSignal) => Promise<GrantCapabilityPreview>;
export type GrantCapabilityInput = {
  expectedConfigRevision: number;
  subject?: string;
  grantCapabilityEdits: Record<string, GrantCapabilityEdit>;
  userGrantEdits?: ShareSettingsPatch["userGrantEdits"];
  shareTokenLimit?: number;
};

const knownOperation = (operation: unknown): operation is ShareOperation => SHARE_OPERATIONS.includes(operation as ShareOperation);

export function parseGrantCapabilityPreview(value: unknown, shareId: string, input: GrantCapabilityInput): GrantCapabilityPreview {
  const data = value as GrantCapabilityPreview;
  if (!data || data.displayVersion !== 3 || data.shareId !== shareId
    || data.configRevision !== input.expectedConfigRevision || data.subject !== input.subject
    || typeof data.ready !== "boolean" || typeof data.unavailable !== "boolean"
    || !Array.isArray(data.rows) || data.rows.length > SHARE_OPERATIONS.length
    || data.rows.some(row => !row || !knownOperation(row.operation) || typeof row.available !== "boolean"
      || typeof row.selected !== "boolean" || typeof row.needsReconfirm !== "boolean" || row.usdAvailable !== undefined && typeof row.usdAvailable !== "boolean" || !validCodexBilling(row.codexBilling))
    || data.requiredAcknowledgements && (!Array.isArray(data.requiredAcknowledgements)
      || data.requiredAcknowledgements.some(ack => !ack || typeof ack.scope !== "string"
        || typeof ack.condition !== "string" || !knownOperation(ack.operation)))) {
    throw new Error("CAPABILITY_STATE_CHANGED");
  }
  return data;
}

export function changedGrantCapabilities(next: ShareUserGrantMap, saved: ShareUserGrantMap) {
  const edits: Record<string, GrantCapabilityEdit> = {};
  for (const [email, grant] of Object.entries(next)) {
    if (!grant.active || grant.role?.startsWith("token_market") || grant.manager === "routerShareMarket") continue;
    const previous = saved[email];
    const before = previous?.active && previous.manager !== "routerShareMarket" ? previous.policy.allowedOperations ?? [] : [];
    const operations = [...(grant.policy.allowedOperations ?? [])].sort();
    const reconfirm = grant.reconfirmOperations?.filter(op => operations.includes(op));
    if (operations.length === before.length && operations.every(op => before.includes(op)) && !reconfirm?.length) continue;
    edits[email] = { operations, ...(reconfirm?.length ? { reconfirm } : {}), expectedRevision: previous?.revision ?? 0 };
  }
  return edits;
}

export function needsGrantCapabilityReview(patch: ShareSettingsPatch, saved: ShareUserGrantMap) {
  if (patch.grantCapabilityEdits && Object.keys(patch.grantCapabilityEdits).length) return true;
  return Object.entries(saved).some(([email, grant]) => grant.active && grant.manager !== "routerShareMarket"
    && !!grant.policy.allowedOperations?.length && (patch.tokenLimit != null || !!patch.userGrantEdits?.[email]?.policy));
}

export type GrantCapabilityConfirm = (labels: string[]) => Promise<boolean>;

/** Review at the outer save boundary so sign-in or configuration changes cannot reuse a draft approval. */
export async function reviewGrantCapabilities(
  request: GrantCapabilityRequest,
  shareId: string,
  revision: number,
  patch: ShareSettingsPatch,
  zh: boolean,
  confirm: GrantCapabilityConfirm,
): Promise<CapabilityConsent | null> {
  const preview = await request(shareId, {
    expectedConfigRevision: revision, grantCapabilityEdits: patch.grantCapabilityEdits ?? {},
    userGrantEdits: patch.userGrantEdits, shareTokenLimit: patch.tokenLimit,
  });
  if (!preview.ready || !preview.previewCredential || !preview.expiresAt || preview.expiresAt <= Date.now()) {
    throw new Error("GRANT_PREVIEW_EXPIRED");
  }
  const conditions = preview.requiredAcknowledgements ?? [];
  if (conditions.length) {
    const labels = [...new Set(conditions.map(ack => ack.scope + " · " + OPERATION_LABELS[ack.operation][zh ? 0 : 1]))];
    if (!await confirm(labels)) return null;
  }
  return { credential: preview.previewCredential, acceptUncovered: conditions.map(ack => ack.condition) };
}

/**
 * One Share settings write. The operation id is the server's idempotency key:
 * retrying the same draft (same share, revision, sign-in and patch) reuses it,
 * so a replay after a lost response can never apply twice.
 */
export type SettingsAttempt = { key: string; operationId: string; patch: ShareSettingsPatch };

const settingsAttemptKey = (shareId: string, revision: number, login: string, patch: ShareSettingsPatch) =>
  JSON.stringify([shareId, revision, login, patch]);

export function prepareSettingsAttempt({ previous, shareId, revision, patch, login }: {
  previous?: SettingsAttempt; shareId: string; revision: number; patch: ShareSettingsPatch; login: string;
}): SettingsAttempt {
  const key = settingsAttemptKey(shareId, revision, login, patch);
  return previous?.key === key ? previous : { key, operationId: crypto.randomUUID(), patch };
}

export async function prepareGrantSettingsAttempt({
  previous, request, shareId, revision, patch, login, zh, confirm,
}: {
  previous?: SettingsAttempt;
  request: GrantCapabilityRequest;
  shareId: string;
  revision: number;
  patch: ShareSettingsPatch;
  login: string;
  zh: boolean;
  confirm: GrantCapabilityConfirm;
}): Promise<SettingsAttempt | null> {
  const key = settingsAttemptKey(shareId, revision, login, patch);
  if (previous?.key === key) return previous;
  const consent = await reviewGrantCapabilities(request, shareId, revision, patch, zh, confirm);
  return consent ? {
    key, operationId: crypto.randomUUID(), patch: { ...patch, capabilityConsent: consent },
  } : null;
}
