import { ApiError, parseJson } from "@/lib/api";
import type { ClientLeaseChange } from "./client-lease-change";
import type { ClientAiReach } from "./client-ai-reach";
import type { MessageKey } from "@/lib/i18n";
import { authFetch, type AuthState } from "@/lib/auth";
import type { MarketWalletQuoteFunding, ProviderContact } from "@/lib/types";

export type ListingAvailability =
  | "available" | "occupied" | "share_in_use" | "paused" | "upgrade_required" | "offline" | "upgrading"
  | "switching" | "unavailable" | "locking" | "unlocking" | "unlisted";

export type ClientBuyerAction = "rent" | "self_rent" | "request_access" | "login" | "unavailable";

/** The seller's rentals to others over the last 90 days, counted by the Router. */
export type SellerRentalRecord = {
  /** Any rental at any time, so "never rented" differs from "not lately". */
  everRented: boolean;
  rentals: number;
  active: number;
  /** Taken back before the tenant's own time was up, whatever reason was given. */
  reclaimed: number;
  violationClaimed: number;
  /** Null while there are too few rentals to not describe a single buyer. */
  longestDays: number | null;
  medianDays: number | null;
  medianReclaimHours: number | null;
  frequentReclaims: boolean;
};

export type OnlineListing = {
  idleRelease?: boolean;
  maintenance?: import("@/lib/market-maintenance").Maintenance | null;
  installationId: string;
  providerId: string | null;
  label: string;
  revision: number;
  state: string;
  owned: boolean;
  cyclePriceMinor: number;
  freeDays: number | null;
  trialHours: number;
  country: string | null;
  egressIp: string | null;
  aiReach?: ClientAiReach;
  egressDiffers: boolean;
  hardware?: {
    arch: string;
    cpu: number | null;
    memoryBytes: number | null;
    diskBytes: number | null;
  };
  clientUrl: string | null;
  /** The tenant rents this Client's own subdomain (`label`); older Routers omit it. */
  physicalHost?: boolean;
  /** Public URL of that subdomain, present when `physicalHost` is true. */
  hostUrl?: string | null;
  lastError: string | null;
  consoleUnreachable?: boolean;
  /** First confirmed failure, visible to the seller only. */
  consoleUnreachableSince?: number | null;
  attempts: number | null;
  healthy: boolean;
  occupied: boolean;
  observedAt: number | null;
  registeredAt?: string;
  availability?: ListingAvailability;
  buyerAction?: ClientBuyerAction;
  buyerBlockReason?: "approval_pending" | "access_denied" | "paid_offer_unavailable" | "free_allowance_exhausted";
  /** Seller policy for this listing's pricing tier; older Routers omit it. */
  accessPolicy?: "open" | "approval";
  exclusiveManagement?: boolean;
  ownerRental?: boolean;
  onlineRate24h: number | null;
  observedMinutes24h: number;
  observationCoverage24h: number;
  /** Last 30 UTC days; older Routers omit these. */
  onlineRate30d?: number | null;
  observedMinutes30d?: number;
  observedDays30d?: number;
  /** Seller's public title; the card falls back to `label`. */
  title?: string | null;
  sellerEmail?: string;
  /** Seller account's blocked requests in the last 30 days; omitted at 0. */
  violations30d?: number;
  /** Omitted by older Routers and while it cannot be read. */
  rentalRecord?: SellerRentalRecord;
};

export type OnlineListingSyncStatus = {
  state: string;
  hostSyncState: "confirmed" | "pending" | "waiting_reconnect" | "after_rental";
  unlistedAt: number | null;
  commandAttempts: number;
  lastError: string | null;
  lastAttemptAt: number | null;
};

export type ListingBlocker =
  | "already_listed" | "listing_changed" | "owner_unverified" | "inactive" | "upgrade_required"
  | "offline" | "share_in_use" | "workspace_busy" | "control_unavailable" | "console_unreachable"
  | "egress_unverified" | "hardware_unavailable" | "provider_verification"
  | "email_verification" | "provider_paused" | "provider_conflict";

export type ClientShareUse = {
  buyers: number;
  shares: {
    shareId: string;
    name: string;
    buyers: number;
    endsMs: number | null;
    trial: boolean;
    renewable: boolean;
  }[];
};

export type ListingPreflight = {
  shareUse?: ClientShareUse | null;
  ready: boolean;
  paidReady: boolean;
  paidBlocker?: ListingBlocker | null;
  blocker?: ListingBlocker | null;
  probeStatus?: "skipped" | "unreachable" | "completed";
  countryCode?: string | null;
  aiReach?: ClientAiReach;
  resource?: OnlineListing["hardware"];
  // Earlier Routers only returned these individual checks.
  checks: Record<"ownerVerified" | "activated" | "capable" | "shareClear" | "unlisted", boolean>;
  online: boolean;
  exclusiveManagement?: boolean;
  workspace: boolean;
  egress: boolean;
  hardware: boolean;
};

export function listingBlocker(check: ListingPreflight): ListingBlocker | null {
  if (check.blocker) return check.blocker;
  if (check.ready === true && typeof check.paidReady === "boolean") return null;
  if (!check.checks) return "control_unavailable";
  if (check.checks.unlisted === false) return "already_listed";
  if (check.checks.ownerVerified === false) return "owner_unverified";
  if (check.checks.activated === false) return "inactive";
  if (check.checks.capable === false) return "upgrade_required";
  if (check.checks.shareClear === false) return "share_in_use";
  if (check.online === false) return "offline";
  // A legacy response initializes the remote flags to false even when the
  // signed status never arrived. Workspace or hardware success confirms receipt.
  const receivedStatus = check.probeStatus === "completed" || typeof check.exclusiveManagement === "boolean"
    || check.workspace === true || check.hardware === true;
  if (!receivedStatus) return "control_unavailable";
  if (check.exclusiveManagement === false) return "upgrade_required";
  if (check.workspace === false) return "workspace_busy";
  if (check.hardware === false) return "hardware_unavailable";
  if (check.egress === false) return "egress_unverified";
  return "control_unavailable";
}

export type ClientLeaseOutage = {
  startedAt: number | null;
  continuousSeconds: number;
  weekSeconds: number;
  exitFree: boolean;
  waitSeconds: number;
};

export type ClientPriceChange = {
  version: string;
  priceMinor: number;
  effectiveAt: number;
  agreedAt: number | null;
};

/** What an early reclaim would pay the tenant now, out of this rental's income. */
export type ClientReclaimEstimate = { rateBps: number; capUnits: string; payableUnits: string };

export type OnlineLease = {
  consoleUnreachable?: boolean;
  maintenance?: import("@/lib/market-maintenance").Maintenance | null;
  outage?: ClientLeaseOutage | null;
  change?: ClientLeaseChange | null;
  /** Business deadline in seconds. No deadline for a renewing or open-ended lease. */
  endingAt?: number | null;
  canOpen?: boolean;
  shareIds?: string[];
  tokenShareIds?: string[];
  setup?: { account: boolean; connected: boolean; called: boolean; pending: boolean };
  activationDeadline?: number;
  leaseId: string;
  terminationId: string | null;
  installationId: string;
  alias: string;
  clientUrl: string;
  state: string;
  createdAt: number;
  activatedAt: number | null;
  cutoffAt?: number | null;
  releasedAt?: number | null;
  cyclePriceMinor: number;
  country: string | null;
  autoRenew: boolean;
  holdStatus: "active" | "captured" | "released" | null;
  events: { kind: string; at: number; count?: number }[];
  title?: string | null;
  /** Full egress IP, only while the rental runs. */
  egressIp?: string | null;
  aiReach?: ClientAiReach;
  reclaimEffectiveAt?: number | null;
  reclaimMode?: "notice" | "immediate" | "idle" | null;
  reclaimReason?: ReclaimReason | null;
  idle?: ClientIdle;
  idleDays?: number | null;
  endReason?: string | null;
  contractId?: string | null;
  afterTrial?: "continue" | "end" | null;
  contractStatus?: string | null;
  paidStarted?: boolean;
  /** First Share created in this workspace, for the setup checklist. */
  shareUrl?: string | null;
  selfRental?: boolean;
  sellerEmail?: string;
  sellerContacts?: ProviderContact[];
  /** The seller's explanation, before and after the reclaim. */
  reclaimNote?: string | null;
  /** Only while a reclaim that owes something is on its way. */
  reclaimCompensation?: ClientReclaimEstimate | null;
  /** The rental ended because the seller reclaimed it. */
  reclaimed?: boolean;
  egressDiffers?: boolean;
} & ClientLeaseTermFields;
export type ClientIdle = { days: number; elapsedDays: number };
export type ReclaimReason = "need_machine" | "tenant_violation" | "other" | "idle";
export function knownReclaimReason(value: unknown): ReclaimReason | null {
  return value === "need_machine" || value === "tenant_violation" || value === "other" || value === "idle" ? value : null;
}
export type OnlineSellerItem = {
  idle?: { elapsedDays: number; neverUsed: boolean; canReclaimUnused: boolean };
  interrupted?: boolean;
  change?: ClientLeaseChange | null;
  changeWaiver?: ClientLeaseChange | null;
  shareUse?: ClientShareUse;
  terminationId: string | null;
  id: string;
  listingId: string | null;
  label: string;
  state: string;
  cyclePriceMinor: number;
  tenantEmail: string | null;
  title?: string | null;
  paused?: boolean;
  hostSyncPending?: boolean;
  syncRetryAvailable?: boolean;
  reclaimEffectiveAt?: number | null;
  reclaimMode?: "notice" | "immediate" | "idle" | null;
  reclaimable?: boolean;
  /** Absent for a trial, a free rental and one signed under the older terms. */
  reclaimCompensation?: ClientReclaimEstimate | null;
  /** Taken from this rental's income for an early reclaim. */
  reclaimPaidUnits?: string | null;
  startedAt?: number | null;
  endReason?: string | null;
  /** Service time of the current period, as settlement recorded it. */
  availableSeconds?: number | null;
  unavailableSeconds?: number | null;
  settledThrough?: string | null;
  /** Earned so far (wallet units): rent net of the platform fee plus compensation. */
  incomeUnits?: string | null;
  /** Tenant account's blocked requests in the last 30 days; omitted at 0. */
  violations30d?: number;
} & Partial<ClientLeaseTermFields>;

/**
 * Business dates of a rental, as the Router derives them. None of them is the
 * access window (`grant_until`), which runs past a trial, rolls forward for
 * open-ended free rentals and adds grace to a paid month.
 */
export type ClientLeaseTermFields = {
  priceChange?: ClientPriceChange | null;
  nextPriceMinor?: number | null;
  followingMonthAt?: number;

  /** Deadline to fund a paused paid rental, in Unix seconds. */
  suspensionEndsAt?: number | null;
  /** End of the paid month, once one is paid and the contract still runs. */
  paidThrough?: number | null;
  /** The next wallet charge: only a running rental set to renew. */
  nextChargeAt?: number | null;
  /** Real end of a fixed free term. */
  termEndsAt?: number | null;
  /** When a leaving rental stopped serving. */
  endedAt?: number | null;
  /** Trial time left, only while the rental is in its trial. */
  trialSecondsRemaining?: number | null;
};

export type ClientLeaseTerm =
  | { labelKey: "clientMarket.term.trial"; params: { seconds: number } }
  | { labelKey: "clientMarket.term.ended" | "clientMarket.term.nextCharge" | "clientMarket.term.paidThrough" | "clientMarket.term.ends"; params: { date: number } }
  | { labelKey: "clientMarket.term.ending" | "clientMarket.term.billingOnActivation" | "clientMarket.term.noEnd"; params: Record<string, never> };

const LEASE_STATES = new Set(["starting", "active", "ending", "cleaning", "released"]);

/**
 * The one date line of a rental, for the tenant and the seller alike. "Next
 * charge" appears only while an active rental renews; a leaving rental never
 * shows a future date. Null for a row that is not a rental.
 */
export function clientLeaseTerm(lease: ClientLeaseTermFields & { state: string; cyclePriceMinor: number }): ClientLeaseTerm | null {
  if (!LEASE_STATES.has(lease.state)) return null;
  if (lease.endedAt || !["starting", "active"].includes(lease.state)) {
    return lease.endedAt
      ? { labelKey: "clientMarket.term.ended", params: { date: lease.endedAt } }
      : { labelKey: "clientMarket.term.ending", params: {} };
  }
  if (lease.suspensionEndsAt) return null;
  if ((lease.trialSecondsRemaining ?? 0) > 0) return { labelKey: "clientMarket.term.trial", params: { seconds: lease.trialSecondsRemaining! } };
  if (lease.nextChargeAt) return { labelKey: "clientMarket.term.nextCharge", params: { date: lease.nextChargeAt } };
  if (lease.paidThrough) return { labelKey: "clientMarket.term.paidThrough", params: { date: lease.paidThrough } };
  if (lease.termEndsAt) return { labelKey: "clientMarket.term.ends", params: { date: lease.termEndsAt } };
  return lease.cyclePriceMinor > 0
    ? { labelKey: "clientMarket.term.billingOnActivation", params: {} }
    : { labelKey: "clientMarket.term.noEnd", params: {} };
}

/** Rent comes back only when the seller takes the Client before the paid month ends. */
export function clientReclaimBannerKey(reclaimAt: number, paidThrough?: number | null) {
  return paidThrough && reclaimAt < paidThrough ? "clientMarket.mine.reclaimBanner" as const : "clientMarket.mine.reclaimAtEndBanner" as const;
}

/** `clientLeaseTerm` as text, with the caller's own date and duration formats. */
export function clientLeaseTermText(
  term: ClientLeaseTerm | null,
  t: (key: MessageKey, values?: Record<string, string | number>) => string,
  formatDate: (seconds: number) => string,
  formatDuration: (seconds: number) => string,
) {
  if (!term) return "";
  const params = term.params as { date?: number; seconds?: number };
  return t(term.labelKey, {
    ...(params.date != null ? { date: formatDate(params.date) } : {}),
    ...(params.seconds != null ? { duration: formatDuration(params.seconds) } : {}),
  });
}

export type OnlineQuote = {
  maintenance?: import("@/lib/market-maintenance").Maintenance | null;
  id: string;
  walletFunding: MarketWalletQuoteFunding | null;
  terms: {
    cyclePriceMinor: number;
    selfRental?: boolean;
    idleRelease?: boolean;
    listingPriceMinor?: number;
    autoRenew: boolean;
    trialSeconds: number;
    freeDays: number | null;
    freeSecondsRemaining?: number | null;
    hostLabel?: string | null;
    terminationPolicy: { version: number; rateBps: number };
    /** The seller pays the same rate for taking the Client back early. */
    reclaimCompensation?: boolean;
  };
  expiresAt: number;
  expiresInSeconds?: number;
};

const workspaceErrorMessages = new Map<string, MessageKey>([
  ["CLIENT_CONSOLE_UNREACHABLE", "clientMarket.checkout.consoleUnavailable"],
  ["CLIENT_RENT_QUOTE_EXPIRED", "lease.quoteStale"],
  ["CLIENT_FREE_ALLOWANCE_EXHAUSTED", "lease.freeAllowanceExhausted"],
  ["CLIENT_TRIAL_ONLY_LIMIT", "clientMarket.checkout.trialOnlyLimit"],
  ["CLIENT_TRIAL_ONLY_UNAVAILABLE", "clientMarket.checkout.trialOnlyUnavailable"],
  ["CLIENT_TRIAL_ENDED", "clientMarket.checkout.trialEnded"],
  ["CLIENT_PRICE_CHANGED", "clientMarket.price.stale"],
  ["CLIENT_PRICE_UNAVAILABLE", "clientMarket.price.afterPaid"],
  ["CLIENT_PRICE_AGREED", "clientMarket.price.fixed"],
  ["CLIENT_UNUSED_UNAVAILABLE", "clientMarket.idle.unavailable"],
  ["CLIENT_UNUSED_TOO_SOON", "clientMarket.idle.early"],
  ["CLIENT_UNUSED_IN_USE", "clientMarket.idle.inUse"],
  ["CLIENT_RECLAIM_PENDING", "clientMarket.reclaim.pending"],
  ["CLIENT_RECLAIM_EXPLANATION_REQUIRED", "clientMarket.reclaim.explanationRequired"],
  ["CLIENT_RENTAL_ENDING", "clientMarket.reclaim.ending"],
  ["CLIENT_LISTING_TITLE_INVALID", "clientMarket.listing.titleError"],
  ["workspace_leased", "lease.locked"],
  ["unlist_first", "lease.unlistFirst"],
  ["tenant_session_required", "lease.tenantLogin"],
  ["lease_ended", "lease.ended"],
  ["lease_starting", "lease.awaiting"],
  ["MARKET_RENTALS_PAUSED", "market.rentalsPaused"],
  ["MARKET_ACCESS_REQUIRED", "clientMarket.shop.accessRequired"],
]);

export function onlineMarketError(error: unknown, t: (key: MessageKey) => string) {
  if (error instanceof ApiError) {
    const known = workspaceErrorMessages.get(error.code || "");
    if (known) return t(known);
    if (error.status === 401) return t("lease.tenantLogin");
    if (error.status === 409) return t("lease.offerChanged");
    if (error.status >= 500) return t("lease.controlUnavailable");
  }
  return error instanceof Error ? error.message : String(error);
}

export async function onlineRequest<T>(path: string, method = "GET", body?: unknown, signal?: AbortSignal, auth?: AuthState) {
  const response = await authFetch(`/v1/client-market/online/${path}`, {
    method,
    cache: "no-store",
    signal,
    ...(body === undefined
      ? {}
      : {
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        }),
  }, auth);
  return parseJson<T>(response);
}

export function leaseExpiryTime(end: number | null | undefined, locale: string, now = Date.now()) {
  const seconds = (end ?? 0) - Math.floor(now / 1000);
  if (!Number.isSafeInteger(seconds) || seconds <= 0 || seconds > 72 * 3600) return null;
  const [size, unit] = seconds >= 2 * 86400 ? [86400, "day"] as const
    : seconds >= 3600 ? [3600, "hour"] as const : seconds >= 60 ? [60, "minute"] as const : [1, "second"] as const;
  return new Intl.RelativeTimeFormat(locale).format(Math.floor(seconds / size), unit);
}

export async function downloadWorkspaceBackup(id: string) {
  const response = await authFetch(`/v1/client-market/online/leases/${encodeURIComponent(id)}/backup`, {
    method: "POST", cache: "no-store",
  });
  if (!response.ok || response.headers.get("content-type") !== "application/zip") throw new Error("Backup unavailable");
  const url = URL.createObjectURL(await response.blob());
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = `workspace-${id}.zip`;
  anchor.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

type OnlineCatalog = { listings: OnlineListing[]; rentalsPaused: boolean };

export function getOnlineListings(signal?: AbortSignal) {
  return onlineRequest<OnlineCatalog>("listings?includeAvailableHours24=false", "GET", undefined, signal);
}

export async function getOnlineListing(id: string, signal?: AbortSignal, auth?: AuthState) {
  const { listings } = await onlineRequest<OnlineCatalog>(
    `listings?includeAvailableHours24=false&installationId=${encodeURIComponent(id)}`, "GET", undefined, signal, auth,
  );
  return listings.find((listing) => listing.installationId === id) ?? null;
}

export async function getOwnedOnlineListings(signal?: AbortSignal) {
  const { listings, rentalsPaused } = await onlineRequest<OnlineCatalog>(
    "listings?includeAvailableHours24=false&ownedOnly=true", "GET", undefined, signal,
  );
  return { listings: listings.filter((listing) => listing.owned), rentalsPaused };
}

export type ListingTermsPayload = {
  idleRelease?: boolean;
  priceChange?: { leaseId: string; effectiveAt: number; expectedVersion: string | null };
  cyclePriceMinor: number;
  freeDays: number | null;
  trialHours: number;
  title: string | null;
};

export function withdrawClientPrice(leaseId: string, { priceMinor, version }: ClientPriceChange) {
  return onlineRequest(`leases/${encodeURIComponent(leaseId)}/price-change/withdraw`, "POST", { priceMinor, version });
}

export function updateOnlineListing(installationId: string, terms: ListingTermsPayload) {
  return onlineRequest<{ termsChanged: boolean }>(`installations/${encodeURIComponent(installationId)}/listing`, "PATCH", terms);
}

export function setOnlineListingPaused(installationId: string, paused: boolean) {
  return onlineRequest<{ paused: boolean }>(
    `installations/${encodeURIComponent(installationId)}/listing/${paused ? "pause" : "resume"}`,
    "POST",
  );
}

export type ReclaimRequest = {
  mode: "period_end" | "notice" | "immediate";
  reason: ReclaimReason;
  note: string;
  denyFutureAccess: boolean;
  unlistAfter: boolean;
};

export function reclaimOnlineLease(leaseId: string, request: ReclaimRequest) {
  return onlineRequest<{ leaseId: string; reclaimEffectiveAt: number; state: string }>(
    `leases/${encodeURIComponent(leaseId)}/reclaim`,
    "POST",
    request,
  );
}

export function keepOnlineLease(leaseId: string) {
  return onlineRequest<{ kept: boolean }>(`leases/${encodeURIComponent(leaseId)}/keep`, "POST");
}

export function cancelOnlineReclaim(leaseId: string) {
  return onlineRequest<{ cancelled: boolean; renewalRestored?: boolean }>(`leases/${encodeURIComponent(leaseId)}/reclaim/cancel`, "POST");
}

export function getCurrentOnlineLeases(signal?: AbortSignal) {
  return onlineRequest<{ leases: OnlineLease[] }>("leases?current=true", "GET", undefined, signal);
}

export async function getOnlineLease(leaseId: string, signal?: AbortSignal, auth?: AuthState) {
  const { leases } = await onlineRequest<{ leases: OnlineLease[] }>(
    `leases?current=true&focus=${encodeURIComponent(leaseId)}&leaseId=${encodeURIComponent(leaseId)}`, "GET", undefined, signal, auth,
  );
  return leases.find((lease) => lease.leaseId === leaseId) ?? null;
}

/** The public card name: the seller's title, else the neutral label. */
export function clientDisplayName(item: { title?: string | null; label: string }) {
  return item.title?.trim() || item.label;
}

/** Same rules as the Router: 1–30 characters, one line, no link or contact. */
export function validListingTitle(title: string) {
  const value = title.trim();
  if (!value) return true;
  // Same as the Router's `char::is_control`: C0, DEL and C1 controls.
  if ([...value].length > 30 || /\p{Cc}/u.test(value)) return false;
  const lower = value.toLowerCase();
  if (lower.includes("://") || lower.includes("www.") || lower.includes("@")) return false;
  return !value.split(/\s+/).some((token) => /^.+\.[a-z]{2,10}$/i.test(token));
}

export function getWorkspaceMoves(progress: boolean, signal?: AbortSignal) {
  return onlineRequest<import("./client-moves").Moves>(progress ? "moves?progress=true" : "moves", "GET", undefined, signal);
}

export async function startWorkspaceMove(id: string, source: string | Blob) {
  const lease = "leases/" + encodeURIComponent(id);
  if (typeof source === "string") return onlineRequest<{ id: string }>(lease + "/move", "POST", { oldLeaseId: source });
  // Preserve the original bytes, including 64-bit identifiers and limits.
  return parseJson<{ id: string }>(await authFetch("/v1/client-market/online/" + lease + "/import", {
    method: "POST", cache: "no-store", headers: { "Content-Type": "application/json" }, body: source,
  }));
}

export function cancelWorkspaceMove(id: string) {
  return onlineRequest("moves/" + encodeURIComponent(id) + "/cancel", "POST");
}
