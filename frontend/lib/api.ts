import { applyDashboardPatch } from "./dashboard-patch";
import { parseRequestMetering } from "./share-request-metering";
import type { OwnerAlertEmail } from "./alerting";
import { parseGrantCapabilityPreview, type GrantCapabilityInput } from "./share-grant-capabilities";
import { parseCapabilityPreview } from "@/lib/share-capabilities";
import { authFetch, callerAbortError, readAuthState, waitForCaller, type AuthState } from "@/lib/auth";
import { loginContextKey, sameLoginContext } from "@/lib/password-auth";
import { fixtureFilename } from "@/lib/agent-detection";
import { routerLogParams, type RouterLogPage, type RouterLogScope } from "@/lib/router-log";
import type {
  DashboardResponse,
  RecentRequestEvent,
  ClearMetricsResponse,
  SettingsSnapshot,
  SettingsValidationResponse,
  SettingsUpdateResponse,
  ClientServerReleaseValidation,
  ShareSettingsPatch,
  ShareEditView,
  ShareRequestedModelBlocks,
  ShareClientBanPage,
  ShareClientUnbanResponse,
  ShareAccountRateLimitRecovery,
  ShareConnectionTestRequest,
  ShareConnectionTestResponse,
  ClientOnlineCalendar,
  ShareModelHealthCalendar,
  ShareAvailabilityTimeline,
  ShareUsageRefreshRequest,
  ShareUsageRefreshResponse,
  ImageGenerationRequestLog,
  ShareUsageByEmailResponse,
  ShareListingPricingResponse,
  ShareUserLimitStatusResponse,
  ShareUserUsageBreakdownResponse,
  ShareModelPriceRates,
  ShareModelPricesResponse,
  ShareModelPriceUpsertResult,
  ShareModelPriceDeleteResult,
  ShareModelPriceSuggestionsResponse,
  ShareKey,
  ShareKeyRules,
  UserModelRoutingResponse,
  ModelRoutingHistoryPage,
  GatewayRequestPage,
  UserModelRoutingTestRequest,
  UserModelRoutingTestResponse,
  ReplaceUserModelRoutingRequest,
  ModelRoutingResolveRequest,
  ModelRoutingResolveResponse,
  NotificationSettings,
  UserNotificationHistoryResponse,
  TelegramBindLink,
  AccountUsagePeriod,
  AccountUsageResponse,
  UsageConversationList,
  UsageConversationDetail,
  ProviderUsageResponse,
  UsageCardSettingsResponse,
  UpdateUsageCardSettingsRequest,
  VersionResponse,
  RouterUpgradeOptions,
  RouterUpgradeSettings,
  RouterUpgradeTask,
  MetricsSnapshot,
  MetricsUsersPeriod,
  MetricsUsersResponse,
  HostMetricsInfo,
  MetricsSeriesResponse,
  LlmTopResponse,
  LlmMetricsSnapshot,
  LlmRefusalsResponse,
  LlmUnservedResponse,
  LlmReliabilityResponse,
  MetricEvent,
  AlertChannelState,
  AlertChannelTestResponse,
  UserNotificationChannelState,
  UserNotificationChannelTestResponse,
  AlertIncident,
  AlertingOverview,
  MapDisplaySettings,
  MapDisplaySettingsUpdate,
  AnnouncementSettings,
  AnnouncementSettingsUpdate,
  AnnouncementResponse,
  ClientNotificationDeliveriesResponse,
  ClientChatDeliveriesResponse,
  AdminAuditResponse,
  AgentDetectionStatus,
  DetectionMode,
  CaptureListResponse,
  CaptureResponse,
  StartCaptureRequest,
  CaptureSignaturesQuery,
  CaptureSignaturesResponse,
  LabelCaptureSignatureRequest,
  LabelCaptureSignatureResponse,
  BatchLabelCaptureSignaturesRequest,
  BatchLabelCaptureSignaturesResponse,
  ReevaluateCaptureResponse,
  ClientChatMessage,
  ClientChatMessageListResponse,
  ClientChatRoom,
  ClientChatRoomListResponse,
  ClientChatVisit,
  ClientTunnelSubdomainAvailability,
  ProviderContact,
  MarketProviderList,
  MarketProviderOffers,
  MarketProviderDetail,
  MyMarketProvider,
  ShareMarketCatalog,
  ShareMarketOwnedListings,
  ShareMarketSubscriptions,
  ShareMarketOwnedShare,
  ShareMarketSeatInput,
  ShareMarketReopenListingInput,
  ShareMarketReopenListingResponse,
  ShareMarketRentQuote,
  ShareRentalOrderStatus,
  MarketAccessDashboard,
  MarketAccessInboxSummary,
  MarketAccessRequest,
  MarketAccessTarget,
  MarketCounterparty,
  MarketAccessDecision,
  MarketAccessPricingKind,
  MarketAccessProductKind,
  ClientSubdomainChangePreview,
  ClientSubdomainChangeRequest,
  ClientSubdomainChangeResponse,
  ClientLogsResponse,
  ServerLogEventsResponse,
  ServerLogMeta,
  ServerLogScope,
  ShareRequestLogsPage,
  ShareRecentErrorsResponse,
  ShareControlDeadLetterPage,
} from "@/lib/types";

export class ApiError extends Error {
  readonly status: number;
  readonly code?: string;
  readonly details?: Record<string, unknown>;
  readonly errorId?: string;
  readonly retryAfterSeconds?: number;

  constructor(
    status: number,
    message: string,
    code?: string,
    details?: Record<string, unknown>,
    errorId?: string,
    retryAfterSeconds?: number,
  ) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.details = details;
    this.errorId = errorId;
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

export async function parseJson<T>(response: Response): Promise<T> {
  const data = await response.json().catch(() => ({}));
  if (!response.ok) {
    throw new ApiError(
      response.status,
      data?.message || `HTTP ${response.status}`,
      typeof data?.code === "string" ? data.code : undefined,
      data?.details && typeof data.details === "object" ? data.details : undefined,
      typeof data?.errorId === "string" ? data.errorId : undefined,
      Number(response.headers.get("Retry-After")) || undefined,
    );
  }
  return data as T;
}

type ShareMarketGetCacheEntry = { etag?: string; body: unknown };
const SHARE_MARKET_GET_CACHE_MAX_ENTRIES = 32;
const shareMarketGetCache = new Map<string, ShareMarketGetCacheEntry>();
const shareMarketGetInflight = new Map<string, Promise<unknown>>();
let shareMarketCacheActor: string | undefined;

function selectShareMarketCacheActor() {
  return loginContextKey(readAuthState());
}

function synchronizeShareMarketCacheActor(actor: string) {
  if (shareMarketCacheActor === actor) return;
  shareMarketCacheActor = actor;
  shareMarketGetCache.clear();
  shareMarketGetInflight.clear();
}

function storeShareMarketCacheEntry(key: string, entry: ShareMarketGetCacheEntry) {
  shareMarketGetCache.delete(key);
  shareMarketGetCache.set(key, entry);
  while (shareMarketGetCache.size > SHARE_MARKET_GET_CACHE_MAX_ENTRIES) {
    const oldest = shareMarketGetCache.keys().next().value;
    if (oldest === undefined) break;
    shareMarketGetCache.delete(oldest);
  }
}

function assertCurrentLoginContext(started: AuthState, signal?: AbortSignal) {
  const current = readAuthState();
  if (signal?.aborted || !sameLoginContext(started, current) || loginContextKey(started) !== loginContextKey(current)) {
    throw callerAbortError();
  }
}

async function fetchShareMarketCached<T>(url: string, signal?: AbortSignal): Promise<T> {
  const started = readAuthState();
  const actor = selectShareMarketCacheActor();
  synchronizeShareMarketCacheActor(actor);
  const key = `${actor}\n${url}`;
  let shared = shareMarketGetInflight.get(key) as Promise<T> | undefined;
  if (!shared) {
    const cached = shareMarketGetCache.get(key);
    shared = (async () => {
      const request = async (etag?: string) => authFetch(url, {
        cache: "no-cache",
        headers: etag ? { "If-None-Match": etag } : undefined,
      }, started);
      let response = await request(cached?.etag);
      assertCurrentLoginContext(started);
      if (response.status === 304) {
        if (cached) return cached.body as T;
        response = await request();
      }
      const body = await parseJson<T>(response);
      assertCurrentLoginContext(started);
      if (shareMarketCacheActor === actor) {
        storeShareMarketCacheEntry(key, {
          etag: response.headers.get("etag") || undefined,
          body,
        });
      }
      return body;
    })();
    shareMarketGetInflight.set(key, shared);
    shared.finally(() => {
      if (shareMarketGetInflight.get(key) === shared) shareMarketGetInflight.delete(key);
    }).catch(() => undefined);
  }
  return waitForCaller(shared, signal);
}

type DashboardGetCacheEntry = { etag?: string; body: DashboardResponse };
let dashboardGetCache: { actor: string; entry: DashboardGetCacheEntry } | undefined;

/** Test hook. Production calls go through the login-scoped entry above. */
export function clearDashboardGetCache() {
  dashboardGetCache = undefined;
}

export async function getDashboard(signal?: AbortSignal) {
  const started = readAuthState();
  const actor = loginContextKey(started);
  if (dashboardGetCache && dashboardGetCache.actor !== actor) dashboardGetCache = undefined;
  let cached = dashboardGetCache?.entry;
  for (let attempt = 0; ; attempt++) {
    const etag = cached?.etag;
    const response = await authFetch("/v1/dashboard", {
      cache: attempt ? "no-store" : "no-cache",
      signal,
      headers: etag ? { "If-None-Match": etag, "X-Dashboard-Patch": "1" } : undefined,
    }, started);
    assertCurrentLoginContext(started, signal);
    if (response.status === 304 && cached) {
      const body = { ...cached.body, generatedAt: new Date().toISOString() };
      dashboardGetCache = { actor, entry: { etag, body } };
      return body;
    }
    if (response.status === 304 && !attempt) continue;
    let body = await parseJson<DashboardResponse>(response);
    assertCurrentLoginContext(started, signal);
    const patch = response.headers.get("X-Dashboard-Patch");
    if (patch !== null) {
      try {
        if (patch !== "1" || !cached || !etag) throw new TypeError("Unexpected dashboard patch");
        body = applyDashboardPatch(cached.body, etag, body);
      } catch (error) {
        if (attempt) throw error;
        if (dashboardGetCache?.entry === cached) dashboardGetCache = undefined;
        cached = undefined;
        continue;
      }
    }
    if (loginContextKey(readAuthState()) !== actor) throw callerAbortError();
    dashboardGetCache = { actor, entry: { etag: response.headers.get("etag") || undefined, body } };
    return body;
  }
}

/** The signed-in account's own latest AI requests, for the map's "mine only" view. */
export async function getMyDashboardRequests(signal?: AbortSignal) {
  const started = readAuthState();
  const response = await authFetch("/v1/dashboard/my-requests", { cache: "no-store", signal }, started);
  assertCurrentLoginContext(started);
  const body = await parseJson<{ recentRequestEvents?: RecentRequestEvent[] }>(response);
  assertCurrentLoginContext(started);
  return body.recentRequestEvents ?? [];
}

export async function getClientLogs(installationId: string, signal?: AbortSignal) {
  return parseJson<ClientLogsResponse>(
    await authFetch(`/v1/clients/${encodeURIComponent(installationId)}/logs`, {
      cache: "no-store",
      signal,
    }),
  );
}

export type ServerLogQuery = {
  scope: ServerLogScope;
  installationId?: string;
  clientAlias?: string;
  search?: string;
  cursor?: string;
  limit?: number;
};

function serverLogQueryString(query: ServerLogQuery) {
  const params = new URLSearchParams({ scope: query.scope });
  if (query.installationId) params.set("installationId", query.installationId);
  if (query.clientAlias) params.set("clientAlias", query.clientAlias);
  if (query.search) params.set("search", query.search);
  if (query.cursor) params.set("cursor", query.cursor);
  if (query.limit) params.set("limit", String(query.limit));
  return params.toString();
}

export async function getServerLogMeta() {
  return parseJson<ServerLogMeta>(
    await authFetch("/v1/server-logs/meta", { cache: "no-store" }),
  );
}

export async function getServerLogs(query: ServerLogQuery) {
  return parseJson<ServerLogEventsResponse>(
    await authFetch(`/v1/server-logs/events?${serverLogQueryString(query)}`, {
      cache: "no-store",
    }),
  );
}

export async function exportServerLogs(query: Omit<ServerLogQuery, "cursor" | "limit">) {
  const response = await authFetch(`/v1/server-logs/export?${serverLogQueryString(query)}`, {
    cache: "no-store",
  });
  if (!response.ok) {
    await parseJson(response);
  }
  return response.blob();
}

export async function previewClientSubdomainChange(installationId: string, subdomain: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ subdomain });
  return parseJson<ClientSubdomainChangePreview>(
    await authFetch(`/v1/installations/${encodeURIComponent(installationId)}/subdomain/preview?${query}`, {
      cache: "no-store",
      signal,
    }),
  );
}

export async function changeClientSubdomain(installationId: string, input: ClientSubdomainChangeRequest) {
  return parseJson<ClientSubdomainChangeResponse>(
    await authFetch(`/v1/installations/${encodeURIComponent(installationId)}/subdomain`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function getMapDisplay() {
  return parseJson<MapDisplaySettings>(await authFetch("/v1/map-display", { cache: "no-store" }));
}

export async function updateMapDisplay(update: MapDisplaySettingsUpdate) {
  return parseJson<MapDisplaySettings>(
    await authFetch("/v1/admin/map-display", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(update),
    }),
  );
}

export async function getAnnouncement() {
  const response = await fetch("/v1/announcement", { cache: "no-store" });
  return parseJson<AnnouncementResponse>(response);
}

export async function updateAnnouncement(update: AnnouncementSettingsUpdate) {
  return parseJson<AnnouncementSettings>(
    await authFetch("/v1/admin/announcement", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(update),
    }),
  );
}

export async function dismissShareSettingsEdit(shareId: string, editId: string) {
  return parseJson<{ ok: boolean }>(await authFetch(
    `/v1/shares/${encodeURIComponent(shareId)}/settings-edits/${encodeURIComponent(editId)}/dismiss`,
    { method: "POST" },
  ));
}

export async function getShareSettingsEdit(shareId: string, editId: string, auth?: AuthState) {
  const edit = await parseJson<ShareEditView>(await authFetch(
    `/v1/shares/${encodeURIComponent(shareId)}/settings-edits/${encodeURIComponent(editId)}`,
    { cache: "no-store" },
    auth,
  ));
  if (edit?.id !== editId || edit.shareId !== shareId) throw new Error("Invalid Share settings receipt");
  return edit;
}

/** Server verdict on an edit whose PATCH settled without an answer. */
export type ShareEditAbandonOutcome = { outcome: "exists"; edit: ShareEditView } | { outcome: "abandoned" };

/**
 * Fences `editId` off: if the edit was stored, it is returned; otherwise a late
 * PATCH with that operation id gets 409 SHARE_EDIT_ABANDONED and never lands.
 */
export async function abandonShareSettingsEdit(shareId: string, editId: string, auth?: AuthState): Promise<ShareEditAbandonOutcome> {
  return parseShareEditAbandon(editId, await parseJson<unknown>(await authFetch(
    `/v1/shares/${encodeURIComponent(shareId)}/settings-edits/${encodeURIComponent(editId)}/abandon`,
    { method: "POST" },
    auth,
  )));
}

export function parseShareEditAbandon(editId: string, body: unknown): ShareEditAbandonOutcome {
  const value = body as { outcome?: unknown; edit?: ShareEditView } | null;
  if (value?.outcome === "abandoned") return { outcome: "abandoned" };
  if (value?.outcome === "exists" && value.edit?.id === editId) return { outcome: "exists", edit: value.edit };
  throw new Error("Invalid Share settings abandon response");
}

export function isShareEditAbandoned(error: unknown) {
  return error instanceof ApiError && error.status === 409
    && (error.code === "SHARE_EDIT_ABANDONED" || error.message === "SHARE_EDIT_ABANDONED");
}

/** A seller preview is optional. It must never block saving or listing. */
export async function getShareFreeUserCount(shareId: string, signal?: AbortSignal) {
  try {
    const { count } = await parseJson<{ count: number }>(await authFetch(
      `/v1/shares/${encodeURIComponent(shareId)}/free-users`, { cache: "no-store", signal },
    ));
    return Number.isSafeInteger(count) && count > 0 ? count : 0;
  } catch {
    return 0;
  }
}

export async function getShareAccountResetDetails(shareId: string, expectedConfigRevision: number) {
  return parseJson<import("./types").AccountResetPreview>(await authFetch(
    `/v1/shares/${encodeURIComponent(shareId)}/account-reset-details?expectedConfigRevision=${expectedConfigRevision}`,
    { cache: "no-store" },
  ));
}

export async function previewShareAccountReset(shareId: string, expectedConfigRevision: number,
  policies?: Record<string, import("./types").ShareUserPolicy>): Promise<import("./types").AccountResetPreview> {
  return parseJson<import("./types").AccountResetPreview>(await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/account-reset-preview`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ expectedConfigRevision, policies }),
  }));
}

export async function updateShareSettings(
  shareId: string,
  patch: ShareSettingsPatch,
  baseConfigRevision?: number,
  operationId?: string,
  started?: AuthState,
) {
  const url=`/v1/shares/${encodeURIComponent(shareId)}/settings`;
  const result = await parseJson<{ ok: boolean; edit: ShareEditView; appliedSynchronously: boolean; quotaConversions?: unknown[]; valueQuotaStatuses?: import("./share-value-quota").ValueQuotaStatus[] }>(
    await authFetch(url, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ patch, baseConfigRevision, operationId }),
    }, started),
  );
  if (started) assertCurrentLoginContext(started);
  if (operationId && result?.edit?.id !== operationId) throw new Error("Invalid Share settings response");
  return result;
}

export async function getShareRequestedModelBlocks(shareId: string) {
  return parseJson<ShareRequestedModelBlocks>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/requested-model-blocks`),
  );
}

export type LegacyFilterPreview = {
  app: string; providerId?: string; scope?: string; revision: number; generation: number;
  policy?: import("./types").ShareProviderModelPolicy; legacyModels: string[]; affectedShares: number; apps: string[]; ready: boolean; token: string;
};

export async function previewLegacyModelFilter(shareId: string, app: string) {
  return parseJson<LegacyFilterPreview>(await authFetch("/v1/shares/" + encodeURIComponent(shareId) +
    "/requested-model-blocks/" + encodeURIComponent(app) + "/preview"));
}

export async function replaceShareRequestedModelBlocks(
  shareId: string,
  expectedRevision: number,
  blockedModelsByApp: ShareRequestedModelBlocks["blockedModelsByApp"],
  migration?: {app: string; token: string},
) {
  return parseJson<ShareRequestedModelBlocks>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/requested-model-blocks`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, blockedModelsByApp, migration }),
    }),
  );
}

export async function getShareClientBans(
  shareId: string,
  cursor?: string,
  signal?: AbortSignal,
) {
  const params = new URLSearchParams({ limit: "50" });
  if (cursor) params.set("cursor", cursor);
  return parseJson<ShareClientBanPage>(
    await authFetch(
      `/v1/shares/${encodeURIComponent(shareId)}/client-bans?${params.toString()}`,
      { cache: "no-store", signal },
    ),
  );
}

export async function unbanShareClient(shareId: string, banId: string) {
  return parseJson<ShareClientUnbanResponse>(
    await authFetch(
      `/v1/shares/${encodeURIComponent(shareId)}/client-bans/${encodeURIComponent(banId)}/unban`,
      { method: "POST" },
    ),
  );
}

// Public, but sent with the session: the Router shows the viewer their own email
// and masks the other users' unless the viewer owns the Share or is an admin.
export async function getShareUsageByEmail(
  shareId: string,
  period: "24h" | "1w" | "30d",
) {
  const params = new URLSearchParams({ period });
  return parseJson<ShareUsageByEmailResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/usage-by-email?${params}`, {
      cache: "no-store",
    }),
  );
}

export async function getShareUserLimitStatus(shareId: string) {
  return parseJson<ShareUserLimitStatusResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/user-limit-status`, {
      cache: "no-store",
    }),
  );
}

export async function getShareUserUsageBreakdown(shareId: string, email?: string) {
  const query = email ? `?email=${encodeURIComponent(email)}` : "";
  // Signed in only: managers see any user, others only themselves.
  return parseJson<ShareUserUsageBreakdownResponse>(
    await authFetch(
      `/v1/shares/${encodeURIComponent(shareId)}/user-usage-breakdown${query}`,
      { cache: "no-store" },
    ),
  );
}

function shareModelPricesUrl(shareId: string, modelKey?: string) {
  const base = `/v1/shares/${encodeURIComponent(shareId)}/model-prices`;
  return modelKey == null ? base : `${base}/${encodeURIComponent(modelKey)}`;
}

/** Owner prices of the Share's client; they apply to every Share on it. */
export async function getShareModelPrices(shareId: string, signal?: AbortSignal) {
  return parseJson<ShareModelPricesResponse>(
    await authFetch(shareModelPricesUrl(shareId), { cache: "no-store", signal }),
  );
}

/**
 * Creates (`expectedVersion` null) or replaces (`expectedVersion` = the loaded
 * version) an owner price. A stale version answers 409
 * `MODEL_PRICE_VERSION_CONFLICT`.
 */
export async function upsertShareModelPrice(
  shareId: string,
  modelKey: string,
  input: { displayName?: string; rates: ShareModelPriceRates; expectedVersion: number | null },
) {
  return parseJson<ShareModelPriceUpsertResult>(
    await authFetch(shareModelPricesUrl(shareId, modelKey), {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function deleteShareModelPrice(shareId: string, modelKey: string, expectedVersion: number) {
  const query = new URLSearchParams({ expectedVersion: String(expectedVersion) });
  return parseJson<ShareModelPriceDeleteResult>(
    await authFetch(`${shareModelPricesUrl(shareId, modelKey)}?${query}`, { method: "DELETE" }),
  );
}

/**
 * Up to five catalog models with similar names, as a starting point. A
 * sibling of `model-prices` so that a model named "suggestions" stays priceable.
 */
export async function getShareModelPriceSuggestions(shareId: string, modelKey: string, signal?: AbortSignal) {
  const query = new URLSearchParams({ model: modelKey });
  return parseJson<ShareModelPriceSuggestionsResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/model-price-suggestions?${query}`, { cache: "no-store", signal }),
  );
}

export async function upsertAdminModelPrice(modelKey: string, input: {
  displayName: string;
  expectedEffectiveFrom?: number;
  expectUnpriced?: boolean;
  rates: {
    inputUsdPer1m: string;
    outputUsdPer1m: string;
    cacheReadUsdPer1m: string;
    cacheWrite5mUsdPer1m: string;
    cacheWrite1hUsdPer1m?: string;
  };
}) {
  return parseJson<import("@/lib/types").AdminModelPriceResult>(
    await authFetch(`/v1/admin/model-prices/${encodeURIComponent(modelKey)}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function getAdminModelPrices() {
  return parseJson<import("@/lib/types").AdminModelPriceList>(
    await authFetch("/v1/admin/model-prices", { cache: "no-store" }),
  );
}

export async function getSubscriptionBudgets() {
  return parseJson<import("@/lib/subscription-usage").SubscriptionBudgets>(
    await authFetch("/v1/admin/subscription-budgets", { cache: "no-store" }),
  );
}

export async function saveSubscriptionBudget(edit: import("@/lib/subscription-usage").SubscriptionBudgetEdit) {
  return parseJson<import("@/lib/subscription-usage").SubscriptionBudgets>(
    await authFetch("/v1/admin/subscription-budgets", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(edit),
    }),
  );
}

export async function getAdminModelPriceHistory(modelKey: string) {
  return parseJson<import("@/lib/types").AdminModelPriceHistoryItem[]>(
    await authFetch(`/v1/admin/model-prices/${encodeURIComponent(modelKey)}/history`, { cache: "no-store" }),
  );
}

export async function restoreAdminModelPrice(modelKey: string, expectedEffectiveFrom: number) {
  return parseJson<import("@/lib/types").AdminModelPriceListItem>(
    await authFetch(`/v1/admin/model-prices/${encodeURIComponent(modelKey)}`, {
      method: "DELETE",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedEffectiveFrom }),
    }),
  );
}

export async function getShareListingPricing(listingId: string) {
  return parseJson<ShareListingPricingResponse>(
    await fetch(
      `/v1/share-market/listings/${encodeURIComponent(listingId)}/pricing`,
    ),
  );
}

const keyRequest = <T>(path: string, method?: string, rules?: ShareKeyRules | { block: boolean }, signal?: AbortSignal) =>
  ownRequest<T>("/v1/me/" + path, method, rules, signal);

async function ownRequest<T>(url: string, method = "GET", body?: object, signal?: AbortSignal) {
  const started = readAuthState();
  const timeout = AbortSignal.timeout(12_000);
  const requestSignal = signal ? AbortSignal.any([signal, timeout]) : timeout;
  requestSignal.throwIfAborted();
  const result = await parseJson<T>(await authFetch(url, {
    method, cache: "no-store", signal: requestSignal,
    ...(body && { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }),
  }, started));
  requestSignal.throwIfAborted();
  assertCurrentLoginContext(started);
  return result;
}

export type SecretProtection = {
  block: boolean;
  items: {
    id: number; kind: string; masked: string; seller: string; target: string; share: boolean;
    firstMs: number; lastMs: number; count: number;
  }[];
};
export const getSecretProtection = (signal?: AbortSignal) => keyRequest<SecretProtection>("secret-protection", "GET", undefined, signal);
export const setSecretProtection = (block: boolean) => keyRequest<void>("secret-protection", "PUT", { block });
export const markSecretReplaced = (id: number) => keyRequest<void>(`secret-protection/${id}/replaced`, "POST");

export type LoginDevice = {
  id: string; label: string | null; country: string | null; method: string;
  signedInAt: string; lastUsedAt: string; current: boolean; parked: boolean;
};
async function deviceRequest(path = "", method?: string, signal?: AbortSignal) {
  const { devices } = await ownRequest<{ devices: LoginDevice[] }>("/v1/auth/devices" + path, method, undefined, signal);
  if (!Array.isArray(devices)) throw new Error("Invalid device list");
  return devices;
}
export const getLoginDevices = (signal?: AbortSignal) => deviceRequest("", "GET", signal);
/** Both answer with the devices still signed in. */
export const signOutDevice = (id: string) => deviceRequest(`/${encodeURIComponent(id)}/sign-out`, "POST");
export const signOutOtherDevices = () => deviceRequest("/sign-out-others", "POST");

export async function getShareKeys(signal?: AbortSignal) {
  const rows = await keyRequest<ShareKey[]>("share-keys", "GET", undefined, signal);
  if (!Array.isArray(rows) || !rows.every(k => k && typeof k.id === "string" && Array.isArray(k.shareIds)
      && typeof k.prefix === "string" && !("apiToken" in k))) throw new Error("Invalid API Key response");
  return rows;
}
export const keyShares = () => keyRequest<{ shares: {shareId: string; subdomain: string; canInvoke: boolean}[] }>("shares");
export const createShareKey = (rules: ShareKeyRules) => keyRequest<{ apiToken: string }>("share-keys", "POST", rules);
export const editShareKey = (id: string, rules: ShareKeyRules) => keyRequest<void>(`share-keys/${encodeURIComponent(id)}`, "PUT", rules);
export const disableShareKey = (id: string) => keyRequest<void>(`share-keys/${encodeURIComponent(id)}`, "DELETE");
export const convertShareKey = (id: string) => keyRequest<void>(`share-keys/${encodeURIComponent(id)}/convert`, "POST");
export const issueManagementKey = (reset: boolean) => keyRequest<{ apiToken: string }>(reset ? "api-token/reset" : "api-token", "POST");

export async function getUserModelRouting(signal?: AbortSignal) {
  const started = readAuthState();
  const body = await parseJson<UserModelRoutingResponse>(
    await authFetch("/v1/me/model-routing", { cache: "no-store", signal }, started),
  );
  assertCurrentLoginContext(started);
  return body;
}

/** Plan P5-1. Older Routers answer this path with the web app, not JSON;
 * callers must check the shape (see `isModelRouteTrafficSnapshot`). */
export async function getUserModelRoutingTraffic(cursor: { after?: string; instance?: string }, signal?: AbortSignal) {
  const search = new URLSearchParams();
  if (cursor.after) search.set("after", cursor.after);
  if (cursor.instance) search.set("instance", cursor.instance);
  const query = search.toString();
  return parseJson<unknown>(
    await authFetch(`/v1/me/model-routing/traffic${query ? `?${query}` : ""}`, { cache: "no-store", signal }),
  );
}

export async function getGatewayRequestHistory(search: URLSearchParams, signal: AbortSignal) {
  const started = readAuthState();
  const result = await parseJson<GatewayRequestPage>(
    await authFetch(`/v1/me/model-routing/requests?${search}`, { cache: "no-store", signal }, started),
  );
  assertCurrentLoginContext(started, signal);
  return result;
}

export async function getModelRoutingHistory(before: number | null, signal: AbortSignal) {
  const started = readAuthState();
  const query = before == null ? "" : `?before=${before}`;
  const page = await parseJson<ModelRoutingHistoryPage>(
    await authFetch(`/v1/me/model-routing/history${query}`, { cache: "no-store", signal }, started),
  );
  assertCurrentLoginContext(started, signal);
  return page;
}

/** `agentLayers` replaces every Agent layer, so the caller includes it only
 * when the Router's GET returned `agentLayers`; without it, only the default
 * layer is replaced and the request body is byte-identical to the legacy one. */
export async function replaceUserModelRouting(input: ReplaceUserModelRoutingRequest) {
  const started = readAuthState();
  const { agentLayers, ...legacy } = input;
  const body = await parseJson<UserModelRoutingResponse>(
    await authFetch("/v1/me/model-routing", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(agentLayers ? { ...legacy, agentLayers } : legacy),
    }, started),
  );
  assertCurrentLoginContext(started);
  return body;
}

/** `agentKey` is sent only when set, so default-layer tests keep the legacy body. */
export async function testUserModelRouting(input: UserModelRoutingTestRequest) {
  const { agentKey, ...legacy } = input;
  return parseJson<UserModelRoutingTestResponse>(
    await authFetch("/v1/me/model-routing/test", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(agentKey ? { ...legacy, agentKey } : legacy),
    }),
  );
}

/** Read-only dry run of the saved configuration: no upstream request, no breaker
 * change, no write. Only Routers that return `agentLayers` serve this path. */
export async function resolveUserModelRouting(input: ModelRoutingResolveRequest, signal?: AbortSignal) {
  return parseJson<ModelRoutingResolveResponse>(
    await authFetch("/v1/me/model-routing/resolve", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ agentKey: input.agentKey ?? null, appType: input.appType, model: input.model }),
      cache: "no-store",
      signal,
    }),
  );
}

export async function getMyNotificationSettings() {
  return parseJson<NotificationSettings>(
    await authFetch("/v1/me/notifications", { cache: "no-store" }),
  );
}

export async function sendMyTestEmail() {
  return parseJson<{ ok: boolean }>(
    await authFetch("/v1/me/notifications/email-test", { method: "POST" }),
  );
}

export async function getMyNotificationHistory(params: {
  cursor?: string;
  limit?: number;
  channel?: string;
  status?: string;
} = {}) {
  const query = new URLSearchParams();
  if (params.cursor) query.set("cursor", params.cursor);
  if (params.limit) query.set("limit", String(params.limit));
  if (params.channel && params.channel !== "all") query.set("channel", params.channel);
  if (params.status && params.status !== "all") query.set("status", params.status);
  const suffix = query.size ? `?${query}` : "";
  return parseJson<UserNotificationHistoryResponse>(
    await authFetch(`/v1/me/notifications/history${suffix}`, { cache: "no-store" }),
  );
}

export async function updateMyNotificationSettings(channel: string) {
  return parseJson<NotificationSettings>(
    await authFetch("/v1/me/notifications", {
      method: "PATCH",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ channel }),
    }),
  );
}

export async function createTelegramBindLink() {
  return parseJson<TelegramBindLink>(
    await authFetch("/v1/me/notifications/telegram/bind-link", { method: "POST" }),
  );
}

export async function unbindMyTelegramChat() {
  return parseJson<NotificationSettings>(
    await authFetch("/v1/me/notifications/telegram", { method: "DELETE" }),
  );
}

export async function bindMyBark(pushUrl: string) {
  return parseJson<NotificationSettings>(
    await authFetch("/v1/me/notifications/bark", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ pushUrl }),
    }),
  );
}

export async function unbindMyBark() {
  return parseJson<NotificationSettings>(
    await authFetch("/v1/me/notifications/bark", { method: "DELETE" }),
  );
}

export async function getMyUsageConsumer(period: AccountUsagePeriod | string) {
  const params = new URLSearchParams({ period });
  return parseJson<AccountUsageResponse>(
    await authFetch(`/v1/me/usage/consumer?${params}`, { cache: "no-store" }),
  );
}

export async function getMyUsageConversations(period: AccountUsagePeriod) {
  const params = new URLSearchParams({ period });
  return parseJson<UsageConversationList>(
    await authFetch(`/v1/me/usage/conversations?${params}`, { cache: "no-store" }),
  );
}

export async function getMyUsageConversation(period: AccountUsagePeriod, id: string) {
  const params = new URLSearchParams({ period, id });
  return parseJson<UsageConversationDetail>(
    await authFetch(`/v1/me/usage/conversation?${params}`, { cache: "no-store" }),
  );
}

export async function getMyUsageProvider(period: AccountUsagePeriod | string) {
  const params = new URLSearchParams({ period });
  return parseJson<ProviderUsageResponse>(
    await authFetch(`/v1/me/usage/provider?${params}`, { cache: "no-store" }),
  );
}

export async function getMyUsageCardSettings() {
  return parseJson<UsageCardSettingsResponse>(
    await authFetch("/v1/me/usage-card", { cache: "no-store" }),
  );
}

export type ShareFavoritesResponse = { shareIds: string[] };

export async function getMyShareFavorites(signal?: AbortSignal) {
  return parseJson<ShareFavoritesResponse>(
    await authFetch("/v1/me/share-favorites", { cache: "no-store", signal }),
  );
}

export async function setMyShareFavorite(shareId: string, favorite: boolean) {
  return parseJson<ShareFavoritesResponse>(
    await authFetch(`/v1/me/share-favorites/${encodeURIComponent(shareId)}`, {
      method: favorite ? "PUT" : "DELETE",
    }),
  );
}

export async function updateMyUsageCardSettings(patch: UpdateUsageCardSettingsRequest) {
  return parseJson<UsageCardSettingsResponse>(
    await authFetch("/v1/me/usage-card", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
}

export async function getSettings() {
  return parseJson<SettingsSnapshot>(
    await authFetch("/v1/admin/settings", { cache: "no-store" }),
  );
}

export async function getClientNotificationDeliveries() {
  return parseJson<ClientNotificationDeliveriesResponse>(
    await authFetch("/v1/admin/client-notifications/deliveries", { cache: "no-store" }),
  );
}

export async function getClientChatDeliveries() {
  return parseJson<ClientChatDeliveriesResponse>(
    await authFetch("/v1/admin/chat/deliveries", { cache: "no-store" }),
  );
}

export async function getAdminAudit(limit = 100) {
  const params = new URLSearchParams({ limit: String(limit) });
  return parseJson<AdminAuditResponse>(
    await authFetch(`/v1/admin/audit?${params}`, { cache: "no-store" }),
  );
}

// ---- Agent detection (admin): Owner mode and capture audit ----

const AGENT_DETECTION_BASE = "/v1/admin/agent-detection";

function agentCapturePath(captureId: string, suffix = "") {
  return `${AGENT_DETECTION_BASE}/captures/${encodeURIComponent(captureId)}${suffix}`;
}

export async function getAgentDetection() {
  return parseJson<AgentDetectionStatus>(await authFetch(AGENT_DETECTION_BASE, { cache: "no-store" }));
}

/** 409 `agent_detection_version_conflict` when another admin changed the mode first. */
export async function setAgentDetectionMode(mode: DetectionMode, expectedVersion: number) {
  return parseJson<AgentDetectionStatus>(
    await authFetch(AGENT_DETECTION_BASE, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mode, expectedVersion }),
    }),
  );
}

export async function listAgentCaptures() {
  return parseJson<CaptureListResponse>(await authFetch(`${AGENT_DETECTION_BASE}/captures`, { cache: "no-store" }));
}

export async function startAgentCapture(body: StartCaptureRequest) {
  return parseJson<CaptureResponse>(
    await authFetch(`${AGENT_DETECTION_BASE}/captures`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function stopAgentCapture(captureId: string) {
  return parseJson<CaptureResponse>(await authFetch(agentCapturePath(captureId, "/stop"), { method: "POST" }));
}

/** 204 on success; 409 `agent_capture_still_active` while the session runs. */
export async function deleteAgentCapture(captureId: string) {
  await parseJson<unknown>(await authFetch(agentCapturePath(captureId), { method: "DELETE" }));
}

export async function listAgentCaptureSignatures(captureId: string, query: CaptureSignaturesQuery = {}) {
  const params = new URLSearchParams();
  if (query.verdict && query.verdict !== "all") params.set("verdict", query.verdict);
  if (query.agent) params.set("agent", query.agent);
  if (query.offset) params.set("offset", String(query.offset));
  if (query.limit) params.set("limit", String(query.limit));
  const search = params.toString();
  return parseJson<CaptureSignaturesResponse>(
    await authFetch(agentCapturePath(captureId, `/signatures${search ? `?${search}` : ""}`), { cache: "no-store" }),
  );
}

/** 409 `agent_capture_label_conflict` when the label revision moved. */
export async function labelAgentCaptureSignature(captureId: string, signature: string, body: LabelCaptureSignatureRequest) {
  return parseJson<LabelCaptureSignatureResponse>(
    await authFetch(agentCapturePath(captureId, `/signatures/${encodeURIComponent(signature)}/label`), {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

/** All-or-nothing: one stale revision rejects the whole batch with 409. */
export async function labelAgentCaptureSignatures(captureId: string, body: BatchLabelCaptureSignaturesRequest) {
  return parseJson<BatchLabelCaptureSignaturesResponse>(
    await authFetch(agentCapturePath(captureId, "/labels"), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function reevaluateAgentCapture(captureId: string) {
  return parseJson<ReevaluateCaptureResponse>(await authFetch(agentCapturePath(captureId, "/reevaluate"), { method: "POST" }));
}

/** Downloads the labelled signatures as regression fixtures (`agent-detect-capture-<id8>.json`). */
export async function downloadAgentCaptureFixtures(captureId: string) {
  const response = await authFetch(agentCapturePath(captureId, "/fixtures"), { cache: "no-store" });
  if (!response.ok) await parseJson<unknown>(response);
  const blob = await response.blob();
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = fixtureFilename(captureId);
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(url);
}

export async function requeueClientChatDelivery(deliveryId: string) {
  return parseJson<{ ok: boolean }>(
    await authFetch(`/v1/admin/chat/deliveries/${encodeURIComponent(deliveryId)}/requeue`, {
      method: "POST",
    }),
  );
}

export async function validateSettings(
  expectedRevision: string,
  updates: Record<string, string | null>,
) {
  return parseJson<SettingsValidationResponse>(
    await authFetch("/v1/admin/settings/validate", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, updates }),
    }),
  );
}

export async function validateClientServerRelease(release: string, signal?: AbortSignal) {
  return parseJson<ClientServerReleaseValidation>(
    await authFetch("/v1/admin/client-server-release/validate", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ release }),
      cache: "no-store",
      signal,
    }),
  );
}

export async function saveSettings(
  expectedRevision: string,
  updates: Record<string, string | null>,
) {
  return parseJson<SettingsUpdateResponse>(
    await authFetch("/v1/admin/settings", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, updates }),
    }),
  );
}

/** Deletes leftover env-file entries; the Router refuses any key still read. */
export async function removeUnrecognizedSettingsKeys(expectedRevision: string, keys: string[]) {
  return parseJson<{ removedKeys: string[]; revision: string }>(
    await authFetch("/v1/admin/settings/unrecognized-keys/remove", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, keys }),
    }),
  );
}

export async function getVersion(signal?: AbortSignal) {
  return parseJson<VersionResponse>(await authFetch("/v1/admin/version", { cache: "no-store", signal }));
}

export async function getDatabaseBackup(signal?: AbortSignal) {
  return parseJson<import("@/lib/types").DatabaseBackup>(
    await authFetch("/v1/admin/database-backup", { cache: "no-store", signal }),
  );
}

export async function startDatabaseBackup() {
  return parseJson<{ started: boolean }>(await authFetch("/v1/admin/database-backup", { method: "POST" }));
}

export async function restartService() {
  return parseJson<{ ok: boolean; strategy: string }>(
    await authFetch("/v1/admin/restart", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({}),
    }),
  );
}

export async function upgradeClientInstallation(
  installationId: string,
  restartAfter = true,
  signal?: AbortSignal,
  leaseOperationId?: string,
) {
  return parseJson<{ ok: boolean; taskId: string }>(
    await authFetch(leaseOperationId ? `/v1/client-market/online/leases/${installationId}/upgrade` : `/v1/installations/${installationId}/upgrade`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(leaseOperationId ? { operationId: leaseOperationId } : { restartAfter }),
      signal,
    }),
  );
}

/** Restart a Client: the owner through the installation, the tenant through the lease. */
export async function restartClientInstallation(id: string, leased: boolean, signal?: AbortSignal) {
  return parseJson<{ ok: boolean; operationId: string }>(
    await authFetch(`/v1/${leased ? "client-market/online/leases" : "installations"}/${id}/restart`, {
      method: "POST",
      signal,
    }),
  );
}

export type ClientProcessOperationStatus = {
  operationId: string;
  kind: "shutdown" | "restart";
  status: "pending" | "completed" | "failed";
  error?: string;
  clientOperationId?: string;
  requestedAt: string;
  updatedAt: string;
};

export async function getClientRestartStatus(id: string, operationId: string, leased: boolean, signal?: AbortSignal) {
  const query = new URLSearchParams({ operationId }).toString();
  return parseJson<ClientProcessOperationStatus>(
    await authFetch(`/v1/${leased ? "client-market/online/leases" : "installations"}/${id}/restart/status?${query}`, {
      cache: "no-store",
      signal,
    }),
  );
}

/**
 * Ask a Client to exit gracefully and stay stopped until `tokenswitch-client
 * resume` runs on its host. Restricted to its owner.
 */
export async function shutdownClientInstallation(installationId: string, reason?: string, signal?: AbortSignal) {
  const trimmed = reason?.trim();
  return parseJson<{ ok: boolean; operationId: string }>(
    await authFetch(`/v1/installations/${installationId}/shutdown`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(trimmed ? { reason: trimmed } : {}),
      signal,
    }),
  );
}

export type ClientLifecycleAction = "uninstall" | "delist";
export type ClientLifecyclePlan = {
  label: string; revision: number; operationId: string; shareCount: number; userCount: number;
  online: boolean; forced: boolean; cleanupLocal: boolean; listed: boolean;
};
export type ClientLifecycleResult = {
  operationId: string;
  removal: "retained" | "completed" | "pending";
  cleanup: "requested" | "accepted" | "failed" | "completed" | "offline" | "not_requested" | "unknown";
};
export async function previewClientLifecycle(id: string, action: ClientLifecycleAction, signal: AbortSignal) {
  return parseJson<ClientLifecyclePlan>(await authFetch(`/v1/installations/${encodeURIComponent(id)}/lifecycle/preview`, {
    method: "POST", headers: { "Content-Type": "application/json" }, signal, body: JSON.stringify({ action }),
  }));
}
export async function runClientLifecycle(id: string, action: ClientLifecycleAction, plan: ClientLifecyclePlan, confirmation: string, reason: string, release: boolean) {
  const { revision, operationId, online, cleanupLocal } = plan;
  return parseJson<ClientLifecycleResult>(await authFetch(`/v1/installations/${encodeURIComponent(id)}/${action}`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    signal: AbortSignal.timeout(45_000),
    body: JSON.stringify({ action, confirmation, revision, operationId, online, cleanupLocal, reason, release }),
  }));
}
export async function clientLifecycleStatus(id: string) {
  return parseJson<ClientLifecycleResult>(await authFetch(`/v1/client-lifecycle/operations/${encodeURIComponent(id)}`, { cache: "no-store", signal: AbortSignal.timeout(8_000) }));
}
export async function reservedClients(signal: AbortSignal) {
  return parseJson<{items: Array<{id: string; label: string; revision: number}>}>(await authFetch("/v1/client-lifecycle/reserved", { cache: "no-store", signal }));
}

export type ClientInstallationUpgradeLog = {
  taskId: string;
  step: number;
  totalSteps: number;
  level: "info" | "progress" | "success" | "warn" | "error";
  message: string;
  progress: number | null;
  at: string;
};

export type ClientInstallationUpgradeStatus = {
  taskId: string;
  status: "running" | "success" | "failed";
  restartPending: boolean;
  targetCommitId: string | null;
  failure?: {
    failureCode: string;
    stage: string;
    exitCode?: number | null;
    diagnostic: string;
  } | null;
  logs: ClientInstallationUpgradeLog[];
  statusSync: "reported" | "pending" | "unavailable" | "lost";
  updatedAt: string;
};

export async function getClientInstallationUpgradeStatus(
  installationId: string,
  taskId?: string,
  signal?: AbortSignal,
  leased = false,
) {
  const params = new URLSearchParams();
  if (taskId) params.set("taskId", taskId);
  const query = params.toString();
  return parseJson<ClientInstallationUpgradeStatus>(
    await authFetch(`/v1/${leased ? "client-market/online/leases" : "installations"}/${installationId}/upgrade/status${query ? `?${query}` : ""}`, {
      cache: "no-store",
      signal,
    }),
  );
}

export async function rollbackService() {
  return parseJson<{ ok: boolean; strategy: string; backupPath: string }>(
    await authFetch("/v1/admin/rollback", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({}),
    }),
  );
}

const upgradeSettingsPath = "/v1/admin/upgrade/settings";

function unsupportedUpgradeEndpoint(response: Response) {
  return [404, 405].includes(response.status) ||
    (response.ok && !response.headers.get("content-type")?.includes("application/json"));
}

export async function getRouterUpgradeSettings(signal: AbortSignal, context: AuthState) {
  const response = await authFetch(upgradeSettingsPath, { cache: "no-store", signal }, context);
  if (unsupportedUpgradeEndpoint(response)) return null;
  const settings = await parseJson<RouterUpgradeSettings & { revision: number }>(response);
  if (!settings.rate || !settings.proxy || !Number.isSafeInteger(settings.revision)) throw new Error("Invalid Router upgrade settings");
  // A Router from before the idle wait rejects the `idle` group and option.
  return { ...settings, idle: settings.idle ?? { minutes: null }, idleSupported: !!settings.idle };
}

export async function saveRouterUpgradeSettings(patch: Partial<RouterUpgradeSettings>, context: AuthState, expectedRevision?: number) {
  return parseJson<RouterUpgradeSettings & { revision: number }>(await authFetch(upgradeSettingsPath, {
    method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ...patch, expectedRevision }),
    keepalive: true, signal: AbortSignal.timeout(10000),
  }, context));
}

export async function startUpgrade(options: RouterUpgradeOptions, signal?: AbortSignal, context?: AuthState) {
  const configured = options.maxDownloadBytesPerSecond !== undefined || options.githubProxyBaseUrl !== undefined
    || options.idleMinutes !== undefined;
  const response = configured
    ? await authFetch("/v1/admin/upgrade/start", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(options), signal,
    }, context)
    : await authFetch("/v1/admin/upgrade", { method: "POST", signal }, context);
  if (configured && unsupportedUpgradeEndpoint(response)) {
    throw new ApiError(response.status, "UPGRADE_DOWNLOAD_OPTIONS_UNSUPPORTED");
  }
  return parseJson<{ taskId: string; task: RouterUpgradeTask }>(response);
}

export async function getRouterUpgradeStatus(signal?: AbortSignal, context?: AuthState) {
  return parseJson<{ task: RouterUpgradeTask | null }>(
    await authFetch("/v1/admin/upgrade/status", { cache: "no-store", signal }, context),
  );
}

export async function cancelRouterUpgrade(taskId: string, signal?: AbortSignal, context?: AuthState) {
  return parseJson<RouterUpgradeTask>(await authFetch("/v1/admin/upgrade/cancel", {
    method: "POST", signal, headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ taskId }),
  }, context));
}

export async function skipRouterUpgradeIdleWait(taskId: string, signal?: AbortSignal, context?: AuthState) {
  return parseJson<RouterUpgradeTask>(await authFetch("/v1/admin/upgrade/skip-idle-wait", {
    method: "POST", signal, headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ taskId }),
  }, context));
}

export async function getRouterLogs(scope: RouterLogScope, query: string, before?: string, signal?: AbortSignal) {
  const params = routerLogParams(scope, query, before);
  return parseJson<RouterLogPage>(await authFetch(`/v1/admin/logs/router?${params}`, { cache: "no-store", signal }));
}

export async function downloadRouterLog(scope: RouterLogScope) {
  const response = await authFetch(`/v1/admin/logs/router/download?${routerLogParams(scope)}`, { cache: "no-store" });
  if (!response.ok) throw new ApiError(response.status, "LOG_DOWNLOAD_FAILED");
  const blob = await response.blob();
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = scope === "all" ? "tokenswitch-router.log" : "tokenswitch-router-problems.log";
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(url);
}

export async function getMetricsSnapshot(systemOnly = false) {
  const query = systemOnly ? "?domain=system" : "";
  return parseJson<MetricsSnapshot>(await authFetch("/v1/admin/metrics/snapshot" + query, { cache: "no-store" }));
}

export async function getMetricsUsers(period: MetricsUsersPeriod) {
  return parseJson<MetricsUsersResponse>(await authFetch(`/v1/admin/metrics/users?period=${period}`, { cache: "no-store" }));
}

export async function getMetricsHostInfo() {
  return parseJson<HostMetricsInfo>(await authFetch("/v1/admin/metrics/host/info", { cache: "no-store" }));
}

export async function getMetricsSeries(range: string, step?: string, domain?: string, end?: number) {
  const params = new URLSearchParams({ range });
  if (step) params.set("step", step);
  if (domain) params.set("domain", domain);
  if (end != null) params.set("end", String(end));
  return parseJson<MetricsSeriesResponse>(await authFetch(`/v1/admin/metrics/series?${params}`, { cache: "no-store" }));
}

export async function getLlmSnapshot(range: string, end?: number) {
  const params = new URLSearchParams({ range });
  if (end != null) params.set("end", String(end));
  return parseJson<LlmMetricsSnapshot>(await authFetch('/v1/admin/metrics/llm/snapshot?' + params, { cache: "no-store" }));
}

export async function getLlmMetricsTop(range = "1h", by = "tokens", limit?: number, end?: number) {
  const params = new URLSearchParams({ range, by });
  if (limit != null) params.set("limit", String(limit));
  if (end != null) params.set("end", String(end));
  return parseJson<LlmTopResponse>(await authFetch(`/v1/admin/metrics/llm/top?${params}`, { cache: "no-store" }));
}

export async function getLlmMetricsFailover(range = "1h", limit = 10, end?: number) {
  const params = new URLSearchParams({ range, limit: String(limit) });
  if (end != null) params.set("end", String(end));
  return parseJson<LlmReliabilityResponse>(await authFetch(`/v1/admin/metrics/llm/failover?${params}`, { cache: "no-store" }));
}

export async function getLlmMetricsRefusals(range: string, end: number) {
  const params = new URLSearchParams({ range, end: String(end) });
  return parseJson<LlmRefusalsResponse>(await authFetch(`/v1/admin/metrics/llm/refusals?${params}`, { cache: "no-store" }));
}

export async function getLlmMetricsUnserved(range: string, end?: number) {
  const params = new URLSearchParams({ range });
  if (end != null) params.set("end", String(end));
  return parseJson<LlmUnservedResponse>(await authFetch(`/v1/admin/metrics/llm/unserved?${params}`, { cache: "no-store" }));
}

export async function getMetricEvents(limit = 100) {
  const params = new URLSearchParams({ limit: String(limit) });
  return parseJson<MetricEvent[]>(await authFetch(`/v1/admin/metrics/events?${params}`, { cache: "no-store" }));
}

export async function clearMetrics() {
  return parseJson<ClearMetricsResponse>(await authFetch("/v1/admin/metrics", { method: "DELETE" }));
}

export async function getAlertingOverview(limit = 100, incident?: string | null) {
  const params = new URLSearchParams({ limit: String(limit) });
  if (incident) params.set("incident", incident);
  return parseJson<AlertingOverview>(
    await authFetch(`/v1/admin/alerting/overview?${params}`, { cache: "no-store" }),
  );
}

export async function getAlertingChannels() {
  return parseJson<AlertChannelState[]>(
    await authFetch("/v1/admin/alerting/channels", { cache: "no-store" }),
  );
}

export async function getOwnerAlertEmail() {
  return parseJson<OwnerAlertEmail>(
    await authFetch("/v1/admin/alerting/email", { cache: "no-store" }),
  );
}

export async function testAlertingChannel(channel: string) {
  return parseJson<AlertChannelTestResponse>(
    await authFetch(`/v1/admin/alerting/channels/${encodeURIComponent(channel)}/test`, {
      method: "POST",
    }),
  );
}

export async function getUserNotificationChannels() {
  return parseJson<UserNotificationChannelState[]>(
    await authFetch("/v1/admin/user-notifications/channels", { cache: "no-store" }),
  );
}

export async function testUserNotificationChannel(channel: string) {
  return parseJson<UserNotificationChannelTestResponse>(
    await authFetch(`/v1/admin/user-notifications/channels/${encodeURIComponent(channel)}/test`, {
      method: "POST",
    }),
  );
}

export async function acknowledgeAlertIncident(incidentId: string, note?: string) {
  return parseJson<AlertIncident>(
    await authFetch(`/v1/admin/alerting/incidents/${encodeURIComponent(incidentId)}/acknowledge`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ note: note || null }),
    }),
  );
}

export async function closeAlertIncident(incidentId: string, note?: string) {
  return parseJson<AlertIncident>(
    await authFetch(`/v1/admin/alerting/incidents/${encodeURIComponent(incidentId)}/close`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ note: note || null }),
    }),
  );
}

export async function silenceAlertIncident(incidentId: string, durationSecs: number, note?: string) {
  return parseJson<AlertIncident>(
    await authFetch(`/v1/admin/alerting/incidents/${encodeURIComponent(incidentId)}/silence`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ durationSecs, note: note || null }),
    }),
  );
}

export async function resumeAlertIncident(incidentId: string, note?: string) {
  return parseJson<AlertIncident>(
    await authFetch(`/v1/admin/alerting/incidents/${encodeURIComponent(incidentId)}/resume`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ note: note || null }),
    }),
  );
}

export async function retryAlertDelivery(deliveryId: string) {
  return parseJson<{ ok: boolean }>(
    await authFetch(`/v1/admin/alerting/deliveries/${encodeURIComponent(deliveryId)}/retry`, {
      method: "POST",
    }),
  );
}

export async function getClientChatRoom(installationId: string, signal?: AbortSignal) {
  const data = await parseJson<{ room: ClientChatRoom }>(
    await authFetch(`/v1/chat/clients/${encodeURIComponent(installationId)}/room`, {
      cache: "no-store",
      signal,
    }),
  );
  return data.room;
}

export async function lookupClientChatRooms(visits: ClientChatVisit[], signal?: AbortSignal) {
  const lastReadSeqByInstallation = Object.fromEntries(
    visits.map((visit) => [visit.installationId, visit.lastReadSeq]),
  );
  return parseJson<ClientChatRoomListResponse>(
    await authFetch("/v1/chat/rooms/lookup", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        installationIds: visits.map((visit) => visit.installationId),
        lastReadSeqByInstallation,
      }),
      cache: "no-store",
      signal,
    }),
  );
}

export async function getVisitedClientChatRooms(signal?: AbortSignal) {
  return parseJson<ClientChatRoomListResponse>(
    await authFetch("/v1/chat/rooms", { cache: "no-store", signal }),
  );
}

export async function getClientChatMeta(signal?: AbortSignal) {
  return parseJson<{ totalUnread: number }>(
    await authFetch("/v1/chat/meta", { cache: "no-store", signal }),
  );
}

export async function recordClientChatVisit(roomId: string) {
  const data = await parseJson<{ room: ClientChatRoom }>(
    await authFetch(`/v1/chat/rooms/${encodeURIComponent(roomId)}/visit`, {
      method: "PUT",
    }),
  );
  return data.room;
}

export async function removeClientChatVisit(roomId: string) {
  await authFetch(`/v1/chat/rooms/${encodeURIComponent(roomId)}/visit`, {
    method: "DELETE",
  });
}

export async function importClientChatVisits(visits: ClientChatVisit[]) {
  return parseJson<{ imported: number }>(
    await authFetch("/v1/chat/visits/import", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ visits }),
    }),
  );
}

export async function getClientChatMessages(
  roomId: string,
  options: { beforeSeq?: number; afterSeq?: number; limit?: number; signal?: AbortSignal } = {},
) {
  const params = new URLSearchParams({ limit: String(options.limit || 50) });
  if (options.beforeSeq != null) params.set("beforeSeq", String(options.beforeSeq));
  if (options.afterSeq != null) params.set("afterSeq", String(options.afterSeq));
  return parseJson<ClientChatMessageListResponse>(
    await authFetch(`/v1/chat/rooms/${encodeURIComponent(roomId)}/messages?${params}`, {
      cache: "no-store",
      signal: options.signal,
    }),
  );
}

export async function postClientChatMessage(
  roomId: string,
  body: string,
  clientMessageId: string,
) {
  return parseJson<ClientChatMessage>(
    await authFetch(`/v1/chat/rooms/${encodeURIComponent(roomId)}/messages`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ body, clientMessageId }),
    }),
  );
}

export async function markClientChatRead(roomId: string, lastReadSeq: number) {
  return parseJson<{ ok: boolean; lastReadSeq: number }>(
    await authFetch(`/v1/chat/rooms/${encodeURIComponent(roomId)}/read`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ lastReadSeq }),
    }),
  );
}

export async function deleteClientChatMessage(messageId: string) {
  return parseJson<ClientChatMessage>(
    await authFetch(`/v1/admin/chat/messages/${encodeURIComponent(messageId)}`, {
      method: "DELETE",
    }),
  );
}

// P18: test-connection
export async function getZenTestProbes(shareId: string, app: "codex" | "claude", signal: AbortSignal) {
  const started = readAuthState();
  const result = await parseJson<{ providerId: string; choices: import("./types").ZenTestChoice[] }>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/zen-test-probes?app=${app}`, {
      cache: "no-store", signal, redirect: "error",
    }, started),
  );
  assertCurrentLoginContext(started);
  return result;
}

export async function getZenObservations(shareId: string, app: "codex" | "claude",
  expectedProviderId: string, model: string, signal: AbortSignal) {
  const params = new URLSearchParams({ app, expectedProviderId, model });
  const started = readAuthState();
  const snapshot = await parseJson<import("./zen-observations").ZenSnapshot>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/zen-observations?${params}`, {
      headers: { Accept: "application/vnd.tokenswitch.zen-observations.v2+json" },
      cache: "no-store", signal, redirect: "error",
    }, started),
  );
  assertCurrentLoginContext(started);
  return snapshot;
}

export async function testShareConnection(
  shareId: string,
  req: ShareConnectionTestRequest,
): Promise<ShareConnectionTestResponse> {
  return parseJson<ShareConnectionTestResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/test-connection`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),
  );
}

export async function recoverShareAccountRateLimit(shareId: string, app: string) {
  return parseJson<ShareAccountRateLimitRecovery>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/recover-account-rate-limit`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ app }),
    }),
  );
}

export async function getClientOnlineCalendar(
  installationId: string,
  days = 365,
  signal?: AbortSignal,
): Promise<ClientOnlineCalendar> {
  const params = new URLSearchParams({ days: String(days) });
  return parseJson<ClientOnlineCalendar>(
    await authFetch(
      `/v1/clients/${encodeURIComponent(installationId)}/online-calendar?${params}`,
      { cache: "no-store", signal },
    ),
  );
}

export async function getShareAvailability(shareId: string, signal: AbortSignal) {
  const data = await parseJson<ShareAvailabilityTimeline>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/availability`, { cache: "no-store", signal }),
  );
  if (!data.summary || data.slotMinutes !== 30 || data.slots?.length !== 48) {
    throw new Error("Incomplete availability timeline");
  }
  return data;
}

export async function getShareModelHealthCalendar(
  shareId: string,
  days = 365,
  signal?: AbortSignal,
): Promise<ShareModelHealthCalendar> {
  const params = new URLSearchParams({ days: String(days) });
  return parseJson<ShareModelHealthCalendar>(
    await authFetch(
      `/v1/shares/${encodeURIComponent(shareId)}/model-health-calendar?${params}`,
      { cache: "no-store", signal },
    ),
  );
}

export async function refreshShareUsage(
  shareId: string,
  req: ShareUsageRefreshRequest,
): Promise<ShareUsageRefreshResponse> {
  return parseJson<ShareUsageRefreshResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/refresh-usage`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    }),
  );
}

type OwnerImagePreviews = { remaining: number; images: Record<string,string> };

export async function getOwnerImagePreviews(id: string): Promise<OwnerImagePreviews> {
  return parseJson(await authFetch("/v1/shares/" + encodeURIComponent(id) + "/image-previews", { cache: "no-store" }));
}

export async function repairShareImageHistory(id: string, afterSequence: number) {
  return parseJson<{changed: number; hasMore: boolean; nextSequence: number}>(
    await authFetch("/v1/shares/" + encodeURIComponent(id) + "/image-history/repair", {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ afterSequence }),
    }),
  );
}

export async function setOwnerImagePreviews(id: string, enabled: boolean) {
  const response = await authFetch("/v1/shares/" + encodeURIComponent(id) + "/image-previews", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ enabled }),
  });
  if (!response.ok) await parseJson(response);
}

export async function getShareImageGenerationRequestLogs(
  shareId: string,
  limit = 50,
): Promise<ImageGenerationRequestLog[]> {
  const params = new URLSearchParams({ limit: String(limit) });
  const data = await parseJson<{ logs: ImageGenerationRequestLog[] }>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/image-request-logs?${params}`, {
      cache: "no-store",
    }),
  );
  return data.logs || [];
}

export async function getShareRecentErrors(
  shareId: string,
  options: { statusCode?: number; limit?: number; cursor?: string },
  signal: AbortSignal,
): Promise<ShareRecentErrorsResponse> {
  const params = new URLSearchParams({ view: options.limit ? "history" : "auto" });
  if (options.statusCode !== undefined) params.set("statusCode", String(options.statusCode));
  if (options.limit) params.set("limit", String(options.limit));
  if (options.cursor) params.set("cursor", options.cursor);
  return parseJson<ShareRecentErrorsResponse>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/recent-errors?${params}`, {
      cache: "no-store",
      signal,
    }),
  );
}

export async function shareResponsesWebsocket(shareId: string, signal: AbortSignal) {
  return parseJson<{ providerId?: string | null }>(await authFetch(
    `/v1/shares/${encodeURIComponent(shareId)}/responses-websocket`, { cache: "no-store", signal },
  ));
}

export async function getShareRequestLogs(
  shareId: string,
  options: {
    app?: "claude" | "codex" | "gemini";
    requestKind?: "text" | "image" | "video";
    cursor?: string;
    limit?: number;
  } = {},
): Promise<ShareRequestLogsPage> {
  const params = new URLSearchParams();
  if (options.app) params.set("app", options.app);
  if (options.requestKind) params.set("requestKind", options.requestKind);
  if (options.cursor) params.set("cursor", options.cursor);
  params.set("limit", String(options.limit || 50));
  const page = await parseJson<ShareRequestLogsPage>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/request-logs?${params}`, {
      cache: "no-store",
    }),
  );
  if (page.responsesTimings) {
    for (const log of page.logs) log.responsesTiming = page.responsesTimings[log.requestId];
  }
  return page;
}

export async function getAccountContacts() {
  return parseJson<{ contacts: ProviderContact[]; updatedAt: string }>(
    await authFetch("/v1/account/provider-contacts", { cache: "no-store" }),
  );
}

export async function updateAccountProviderContacts(contacts: ProviderContact[]) {
  return parseJson<{ contacts: ProviderContact[]; updatedAt: string }>(
    await authFetch("/v1/account/provider-contacts", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ contacts }),
    }),
  );
}

export async function getMarketAccessDashboard(signal?: AbortSignal) {
  return parseJson<MarketAccessDashboard>(
    await authFetch("/v1/market-access/dashboard", { cache: "no-store", signal }),
  );
}

export async function getMarketAccessInboxSummary(signal?: AbortSignal) {
  return parseJson<MarketAccessInboxSummary>(
    await authFetch("/v1/market-access/inbox-summary", { cache: "no-store", signal }),
  );
}

export async function updateMarketAccessPolicy(
  productKind: MarketAccessProductKind,
  pricingKind: MarketAccessPricingKind,
  body: { mode: "whitelist" | "blacklist"; riskAcknowledged?: boolean; expectedRevision: number },
) {
  return parseJson<MarketAccessDashboard>(
    await authFetch(`/v1/market-access/policies/${productKind}/${pricingKind}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function upsertMarketCounterparty(body: {
  email: string;
  accessRules: Array<{
    productKind: MarketAccessProductKind;
    pricingKind: MarketAccessPricingKind;
    decision: MarketAccessDecision;
  }>;

}) {
  return parseJson<MarketCounterparty>(
    await authFetch("/v1/market-access/counterparties", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function updateMarketCounterparty(
  id: string,
  body: {
    accessRules: Array<{
      productKind: MarketAccessProductKind;
      pricingKind: MarketAccessPricingKind;
      decision: MarketAccessDecision;
    }>;
    status?: "active" | "revoked";
    expectedRevision: number;
  },
) {
  return parseJson<unknown>(
    await authFetch(`/v1/market-access/counterparties/${encodeURIComponent(id)}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function updateMarketCounterpartiesBatch(body: {
  updates: Array<{
    id: string;
    expectedRevision: number;
    accessRules: Array<{
      productKind: MarketAccessProductKind;
      pricingKind: MarketAccessPricingKind;
      decision: MarketAccessDecision;
    }>;
    status?: "active" | "revoked";

  }>;
}) {
  return parseJson<MarketAccessDashboard>(
    await authFetch("/v1/market-access/counterparties/batch", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function createMarketAccessRequest(body: {
  targetKind: MarketAccessTarget;
  targetId: string;
}) {
  return parseJson<MarketAccessRequest>(
    await authFetch("/v1/market-access/requests", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function approveMarketAccessRequest(
  id: string,
  body: {
    expectedRevision: number;

  },
) {
  return parseJson<MarketAccessDashboard>(
    await authFetch(`/v1/market-access/requests/${encodeURIComponent(id)}/approve`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

export async function rejectMarketAccessRequest(
  id: string,
  expectedRevision: number,
  reason: string,
) {
  return parseJson<MarketAccessDashboard>(
    await authFetch(`/v1/market-access/requests/${encodeURIComponent(id)}/reject`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, reason }),
    }),
  );
}

export async function cancelMarketAccessRequest(id: string, expectedRevision: number) {
  return parseJson<MarketAccessRequest>(
    await authFetch(`/v1/market-access/requests/${encodeURIComponent(id)}/cancel`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision }),
    }),
  );
}

export async function getMarketProviders(signal?: AbortSignal) {
  return parseJson<MarketProviderList>(
    await fetch("/v1/market-providers", { cache: "no-cache", signal }),
  );
}

export async function getMarketProviderOffers(signal?: AbortSignal) {
  return parseJson<MarketProviderOffers>(
    await fetch("/v1/market-providers/offers", { cache: "no-cache", signal }),
  );
}

export async function getMarketProvider(id: string, signal?: AbortSignal) {
  return parseJson<MarketProviderDetail>(
    await fetch(`/v1/market-providers/${encodeURIComponent(id)}`, {
      cache: "no-cache",
      signal,
    }),
  );
}

export async function getMyMarketProvider(signal?: AbortSignal) {
  return parseJson<MyMarketProvider>(
    await authFetch("/v1/account/market-provider", { cache: "no-store", signal }),
  );
}

/** An empty name restores the generated default. */
export async function updateMyMarketProviderDisplayName(displayName: string) {
  return parseJson<MyMarketProvider>(
    await authFetch("/v1/account/market-provider/display-name", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ displayName }),
    }),
  );
}

export async function checkClientTunnelSubdomainAvailability(subdomain: string, installationId?: string) {
  const params = new URLSearchParams({ subdomain });
  if (installationId) params.set("installationId", installationId);
  const response = await authFetch(`/v1/client-tunnel/subdomain-availability?${params}`, { cache: "no-store" });
  if (response.status === 409) return { available: false, reason: "reserved" } satisfies ClientTunnelSubdomainAvailability;
  return parseJson<ClientTunnelSubdomainAvailability>(response);
}

export async function getShareMarketCatalog(signal?: AbortSignal, query = "") {
  return fetchShareMarketCached<ShareMarketCatalog>("/v1/share-market/listings" + (query ? "?" + query : ""), signal);
}

export async function getShareMarketOwnedListings(signal?: AbortSignal) {
  return fetchShareMarketCached<ShareMarketOwnedListings>(
    "/v1/share-market/me/listings",
    signal,
  );
}

export async function getShareMarketRentedListings(signal?: AbortSignal, shareId?: string) {
  const query = shareId ? `?${new URLSearchParams({ shareId })}` : "";
  return fetchShareMarketCached<ShareMarketOwnedListings>(
    `/v1/share-market/me/rented-listings${query}`,
    signal,
  );
}

export async function getShareMarketSubscriptions(
  signal?: AbortSignal,
  cursor?: string,
  limit = 5,
) {
  const query = new URLSearchParams({ limit: String(limit) });
  if (cursor) query.set("cursor", cursor);
  return fetchShareMarketCached<ShareMarketSubscriptions>(
    `/v1/share-market/me/subscriptions?${query.toString()}`,
    signal,
  );
}

export async function getShareMarketOwnedShares(signal?: AbortSignal) {
  return parseJson<ShareMarketOwnedShare[]>(
    await authFetch("/v1/share-market/owned-shares", { cache: "no-store", signal }),
  );
}

export async function getShareMarketSellerSummary(signal?: AbortSignal) {
  return parseJson<{ canSell: boolean }>(await authFetch("/v1/share-market/me/seller-summary", {
    cache: "no-store", signal,
  }, readAuthState()));
}

export function recordShareOnboarding(shareId: string, event: "opened" | "address_copied" | "key_copied" | "load_failed") {
  void authFetch("/v1/share-market/me/onboarding", {
    method: "POST", headers: { "Content-Type": "application/json" },
    signal: AbortSignal.timeout(5000), body: JSON.stringify({ shareId, event }),
  }, readAuthState()).catch(() => undefined);
}

export async function getShareRentalOrderStatus(id: string, signal?: AbortSignal, legacyShareId = false) {
  const path = `/v1/share-market/me/subscriptions/${encodeURIComponent(id)}`;
  const timeout = AbortSignal.timeout(10_000);
  return parseJson<ShareRentalOrderStatus>(await authFetch(legacyShareId ? `${path}?legacyShareId=true` : path, {
    cache: "no-store",
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
  }, readAuthState()));
}

export async function createShareMarketListing(shareId: string, seats: ShareMarketSeatInput[]) {
  return parseJson<{ ok: true; listingId: string }>(
    await authFetch("/v1/share-market/listings", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ shareId, seats }),
    }),
  );
}

export async function addShareMarketSeat(listingId: string, seat: ShareMarketSeatInput) {
  return parseJson<{ ok: true; seatId: string }>(
    await authFetch(`/v1/share-market/listings/${encodeURIComponent(listingId)}/seats`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(seat),
    }),
  );
}

export async function reopenShareMarketListing(
  listingId: string,
  input: ShareMarketReopenListingInput,
) {
  return parseJson<ShareMarketReopenListingResponse>(
    await authFetch(`/v1/share-market/listings/${encodeURIComponent(listingId)}/reopen`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function updateShareMarketSeat(
  seatId: string,
  seat: ShareMarketSeatInput,
  offerRevision: number,
) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/seats/${encodeURIComponent(seatId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ seat, offerRevision }),
    }),
  );
}

export async function deleteShareMarketSeat(seatId: string) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/seats/${encodeURIComponent(seatId)}`, { method: "DELETE" }),
  );
}

export async function closeShareMarketListing(listingId: string) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/listings/${encodeURIComponent(listingId)}`, { method: "DELETE" }),
  );
}

export async function deleteShareMarketListing(listingId: string) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/listings/${encodeURIComponent(listingId)}/delete`, {
      method: "POST",
    }),
  );
}

export async function quoteShareMarketSeat(seatId: string, signal?: AbortSignal) {
  const actor = readAuthState();
  const timeout = AbortSignal.timeout(15_000);
  return parseJson<ShareMarketRentQuote>(
    await authFetch(`/v1/share-market/seats/${encodeURIComponent(seatId)}/quote`, {
      method: "POST",
      signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
    }, actor),
  );
}

export async function rentShareMarketSeat(
  seatId: string,
  quoteId: string,
  idempotencyKey: string,
  autoRenew = false,
  afterTrial: "continue" | "end" | "now" = "continue",
) {
  const actor = readAuthState();
  return parseJson<{ ok: true; replayed: boolean } & ShareRentalOrderStatus>(
    await authFetch(`/v1/share-market/seats/${encodeURIComponent(seatId)}/rent`, {
      method: "POST",
      signal: AbortSignal.timeout(25_000),
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ quoteId, idempotencyKey, autoRenew, afterTrial }),
    }, actor),
  );
}

export async function releaseShareMarketSubscription(subscriptionId: string) {
  const actor = readAuthState();
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/subscriptions/${encodeURIComponent(subscriptionId)}/release`, {
      method: "POST",
    }, actor),
  );
}

export async function forceRevokeShareMarketSubscription(
  subscriptionId: string,
  input: { denyFutureAccess: boolean },
) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/subscriptions/${encodeURIComponent(subscriptionId)}/force-revoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function retryShareMarketSubscriptionGrant(subscriptionId: string) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/share-market/subscriptions/${encodeURIComponent(subscriptionId)}/retry-grant`, {
      method: "POST",
    }),
  );
}

export async function getShareControlDeadLetters(cursor?: string, limit = 20) {
  const query = new URLSearchParams({ limit: String(limit) });
  if (cursor) query.set("cursor", cursor);
  return parseJson<ShareControlDeadLetterPage>(
    await authFetch(`/v1/admin/share-market/control-operations/dead-letters?${query.toString()}`, {
      cache: "no-store",
    }),
  );
}

export async function requeueShareControlDeadLetter(operationId: string) {
  return parseJson<{ ok: true }>(
    await authFetch(`/v1/admin/share-market/control-operations/${encodeURIComponent(operationId)}/requeue`, {
      method: "POST",
    }),
  );
}

export async function getAdminResourcePrices() {
  return parseJson<import("./resource-prices").ResourcePriceState>(
    await authFetch("/v1/admin/resource-prices", { cache: "no-store" }),
  );
}
export async function updateAdminResourcePrices(expectedRevision: number, settings: import("./resource-prices").ResourcePriceSettings) {
  return parseJson<import("./resource-prices").ResourcePriceState>(
    await authFetch("/v1/admin/resource-prices", {
      method: "PUT", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedRevision, settings }),
    }),
  );
}

async function fetchCapabilityPreview(shareId: string, input: unknown, signal?: AbortSignal): Promise<unknown> {
  const started = readAuthState();
  const response = await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/capability-preview`, {method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(input),signal,cache:"no-store"});
  if (!sameLoginContext(started,readAuthState())) throw new DOMException("Sign-in session changed", "AbortError");
  const result=await response.json();
  if (!sameLoginContext(started,readAuthState())) throw new DOMException("Sign-in session changed", "AbortError");
  if (!response.ok) throw new Error(result.message || "Capability preview failed");
  return result;
}

export async function previewShareCapabilities(shareId: string, input: unknown, signal?: AbortSignal) {
  return parseCapabilityPreview(await fetchCapabilityPreview(shareId, input, signal), shareId, input);
}

export async function previewShareGrantCapabilities(shareId: string, input: GrantCapabilityInput, signal?: AbortSignal) {
  return parseGrantCapabilityPreview(await fetchCapabilityPreview(shareId, input, signal), shareId, input);
}

export async function getShareRequestMetering(shareId: string, requestId: string, signal?: AbortSignal) {
  const started = readAuthState();
  const response = await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/request-metering`, {
    method: "POST", headers: {"Content-Type":"application/json"}, body: JSON.stringify({requestId}), signal, cache: "no-store",
  });
  const result = await parseJson<unknown>(response);
  if (!sameLoginContext(started, readAuthState())) throw new DOMException("Sign-in session changed", "AbortError");
  return parseRequestMetering(result, shareId, requestId);
}

export async function getShareCatalog(shareId: string, refresh: boolean, signal: AbortSignal) {
  return parseJson<import("./share-catalog").ShareCatalog>(
    await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/models`, {
      method: refresh ? "POST" : "GET", cache: "no-store", signal,
    }),
  );
}

export async function shareRentalQuotas(signal: AbortSignal) {
  return parseJson<import("./types").RentalQuota[]>(
    await authFetch("/v1/share-market/me/quotas", { signal, cache: "no-store" }),
  );
}

export async function changeShareRental(id: string, action: "activate" | "addons" | "change-plan" | "seller-renewal", body: object) {
  return parseJson<{ ok?: boolean; id?: string }>(
    await authFetch(`/v1/share-market/subscriptions/${encodeURIComponent(id)}/${action}`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body), signal: AbortSignal.timeout(25_000),
    }),
  );
}

export async function downloadChatImage(shareId: string, requestId: string, caller: string) {
  const started = readAuthState();
  if (!caller || caller.toLowerCase() !== started.email?.toLowerCase() ||
      !/^[A-Za-z0-9_-]{1,128}$/.test(requestId)) return false;
  const response = await authFetch(`/v1/shares/${encodeURIComponent(shareId)}/chat-images/${encodeURIComponent(requestId)}`,
    { cache: "no-store", redirect: "error" }, started).catch(error => {
      if (!sameLoginContext(started, readAuthState())) return null;
      throw error;
    });
  if (!response || response.status === 404 || response.status === 410) return false;
  if (!response.ok) throw new Error("Download unavailable");
  const blob = await response.blob();
  const current = readAuthState();
  if (current.loginEpoch !== started.loginEpoch || current.email !== started.email) return false;
  const ext = new Map([["image/png","png"], ["image/jpeg","jpg"], ["image/webp","webp"]]).get(blob.type);
  if (!ext || !blob.size) throw new Error("Invalid image");
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = `${requestId}.${ext}`;
  try { link.click(); } finally { setTimeout(() => URL.revokeObjectURL(url), 30_000); }
  return true;
}
