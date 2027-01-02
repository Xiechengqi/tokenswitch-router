import { authBearerHeaders, authFetch } from "@/lib/auth";
import { parseJson } from "@/lib/api";
import type { TopupMethod, TopupHealth } from "./topup-methods";
import type { Problem } from "@/components/market/claims";

export type MarketFinanceReadiness = {
  topupAvailability: "disabled" | "paused" | "circuit_open" | "approval_required" | "no_channel" | "owner_only" | "public" | "public_down";
  unavailableMethods?: TopupMethod[];
  mode: "disabled" | "shadow" | "enabled";
  version: number;
  newOrdersPaused: boolean;
  newTopupsPaused: boolean;
  codeIntegrated: boolean;
  criticalCases: number;
  staleTopupReviews: number;
  verifiedLiveTopups: number;
  paymentChannelBlockers: { code: string; count: number }[];
  canEnable: boolean;
  webhookUrl?: string;
};

export type MarketWallet = {
  assetCode: "USD";
  postedUnits: string;
  heldUnits: string;
  availableUnits: string;
  /** Balance already due to running services (renewals, metered budgets). */
  committedUnits?: string;
  version: number;
  mode: "disabled" | "shadow" | "enabled";
  canTopup: boolean;
  topupChannelsMissing?: boolean;
  hasWalletActivity: boolean;
  pendingVoucherOrders?: number;
  redeemableVoucherUnits?: string;
  /** `earningsOnly`: only the seller side is held; paying still works. */
  financeHold?: { sinceAt: string; siteWide: boolean; earningsOnly: boolean } | null;
};

export type MarketWalletPage<T> = { items: T[]; nextCursor: string | null };

type StatementSpend = { grossUnits: string; refundUnits: string; netUnits: string; count: number };

export type StatementItem = StatementSpend & Pick<MarketWalletTransaction, "kind" | "market" | "title"> & {
  targetId?: string;
  models?: (StatementSpend & { model: string | null })[];
};

export type MarketWalletStatement = {
  month: string;
  months: string[];
  count: number;
  openingUnits: string;
  closingUnits: string;
  topupUnits: string;
  topupReversalUnits: string;
  externalRefundUnits: string;
  incomeUnits: string;
  transferInUnits: string;
  transferOutUnits: string;
  voucherUnits: string;
  voucherIssueUnits: string;
  voucherRedeemUnits: string;
  otherUnits: string;
  otherInUnits: string;
  otherOutUnits: string;
  spend: StatementSpend;
  previousNetUnits: string | null;
  items: StatementItem[];
};

export type UpcomingCharge = {
  atMs: number;
  kind: "share_renewal" | "client_renewal" | "share_seat_renewal";
  title: string | null;
  targetId: string | null;
  amountUnits: string;
  remainingUnits: string;
};

export type UpcomingCharges = {
  totalUnits: string;
  firstShortfallMs: number | null;
  shortfallUnits: string;
  recentTokenSpend: boolean;
  items: UpcomingCharge[];
};

export type MarketWalletTransaction = {
  id: string;
  /** Display and navigation use the bill kind. New kinds fall back to a neutral label. */
  kind: string;
  market: "token" | "share" | "client" | null;
  title: string | null;
  targetId: string | null;
  detail: {
    requests?: number;
    dailyUsd?: number;
    /** UTC calendar day, only for a daily total. */
    day?: string;
    /** UTC service date for a Share interruption or claim. */
    serviceDay?: string;
    shares?: number;
    days?: number;
    downSeconds?: number;
  };
  sourceKind: string;
  action: string;
  deltaUnits: string;
  heldDeltaUnits: string;
  createdAt: string;
  transferId?: string | null;
  counterpartyEmail?: string | null;
  /** History of the retired user-to-user balance trade (its journals and reservations). */
  legacyTrade?: boolean;
};

export type MarketTopupOrderMode = "cashier" | "direct";

export type BinanceBuyerPayment = {
  state: "review" | "matched" | "credited_received" | "refunded";
  reason: string | null;
  received?: string;
  receivedAt?: string;
  refundReference?: string;
  creditMinor?: number;
  feeMinor?: number;
};

export type TopupPaymentReport = {
  reference: string;
  submittedAt: string;
  count: number;
  result?: "not_found" | "credited" | "refunded" | null;
  chain?: string | null;
};

export type MarketWalletTopup = {
  canReportPayment?: boolean;
  paymentReport?: TopupPaymentReport;
  reversedMinor?: number;
  reversedCreditMinor?: number;
  correctsOrderId?: string;
  correctionOrderId?: string;
  binancePayments?: BinanceBuyerPayment[];
  perpay?: { cnyAmountFen: number; receivedFen: number | null; expiresAt: string | null; review: boolean } | null;
  id: string;
  channelId: string;
  amountMinor: number;
  creditAmountMinor: number;
  platformFeeMinor: number;
  platformFeeRateBps: number;
  policyVersion: number;
  status: string;
  checkoutUrl: string | null;
  createdAt: string;
  autoCloseAt: string | null;
  buyerAbandonedAt: string | null;
  reviewReason: "terminal_payment_marker" | "paid_receipt_invalid" | "paid_terms_review"
    | "paid_amount_short" | "paid_method_not_allowed" | "paid_confirmations_low" | "paid_amount_missing" | null;
  reviewPayable?: string;
  confirmations?: number;
  minimumConfirmations?: number;
  refundReference?: string;
  buyerRecheckRequestedAt: string | null;
  buyerRecheckCompletedAt: string | null;
  buyerRecheckResult: "queued" | "retrying" | "pending" | "verifying" | "review_required" | "credited" | "expired" | "cancelled" | null;
  lastGatewayStatus: string | null;
  lastGatewayCheckedAt: string | null;
  /** Older API responses omit these; treat a missing mode as "cashier". */
  orderMode?: MarketTopupOrderMode;
  paymentTokenId?: string | null;
  hasPaymentInstructions?: boolean;
  localCloseReason?: "never_created" | null;
  paidAt?: string | null;
  /** Buyer-facing projection: four states and the actions allowed. */
  buyerView?: MarketTopupBuyerView;
  /** True when creation returned an existing payable order. */
  reused?: boolean;
};

export type MarketTopupBuyerState = "awaiting_payment" | "confirming" | "credited" | "closed";
export type MarketTopupBuyerView = {
  state: MarketTopupBuyerState;
  canPay: boolean;
  canClose: boolean;
  payUntil: string | null;
};

export type MarketTopupPayabilityReason = "payable" | "buyer_stopped" | "cancel_pending" | "order_changed"
  | "gateway_closed" | "payment_processing" | "gateway_unknown" | "payment_evidence"
  | "deadline_passed" | "checkout_unavailable";

/** In-site (direct mode) payment instructions. `payAddress` and
 * `payableAmount` are present only while `canPay` is true. */
export type MarketTopupPaymentInstructions = {
  gatewayStatus: string;
  canPay: boolean;
  payabilityReason: MarketTopupPayabilityReason | string;
  canCancel: boolean;
  chain: string | null;
  chainName: string | null;
  tokenId: string | null;
  tokenSymbol: string | null;
  minConfirmations: number | null;
  confirmations: number | null;
  payAddress?: string | null;
  payableAmount?: string | null;
  fiatAmountMinor: number;
  expiresAt: string | null;
  serverNow: string;
};

export type MarketTopupGatewayStatus = {
  checkoutOrigin?: string | null;
  checkoutUrl?: string | null;
  gatewayStatus: string;
  canPay: boolean;
  payabilityReason?: MarketTopupPayabilityReason;
  canCancel: boolean;
  canAbandon: boolean;
  selectionDeadline: string | null;
  expiresAt: string | null;
  serverNow: string;
};

export const MARKET_PAYMENT_TOKEN_IDS = [
  "tron-trx", "tron-usdt", "ethereum-eth", "ethereum-usdt", "ethereum-usdc",
  "bsc-bnb", "bsc-usdt", "bsc-usdc", "polygon-usdc", "polygon-usdt0", "base-usdc",
  "arbitrum-usdc", "arbitrum-usdt0", "plasma-usdt0", "x-layer-usdt0",
  "solana-usdc", "solana-usdt", "aptos-usdc", "aptos-usdt",
] as const;

export type MarketPaymentTokenId = (typeof MARKET_PAYMENT_TOKEN_IDS)[number];

export type MarketPaymentChannelRollout = "off" | "canary" | "live";

export type MarketPaymentChannelSettings = {
  orderMode: MarketTopupOrderMode;
  allowedMethods: string[];
  minTopupMinor: number | null;
  maxTopupMinor: number | null;
  feeRateBps: number;
  fixedFeeMinor: number;
  version: number;
};

export type MarketPaymentChannelSettingsInput = {
  orderMode: MarketTopupOrderMode;
  allowedMethods: string[];
  minTopupMinor: number | null;
  maxTopupMinor: number | null;
  feeRateBps: number;
  fixedFeeMinor: number;
  expectedVersion: number;
};

export type MarketPaymentChannel = TopupHealth & {
  stoppedAt?: string | null;
  id: string;
  displayName: string;
  enabled: boolean;
  rolloutState?: MarketPaymentChannelRollout;
  promotedAt?: string | null;
  settings?: MarketPaymentChannelSettings;
  sortOrder: number;
  currentRevision: number;
  version: number;
  archivedAt: string | null;
  verified: boolean;
  webhookMode: "signed" | "poll_only";
  webhookVerifiedAt: string | null;
  webhookVerified: boolean;
  unresolvedTopups: number;
  verifiedLiveTopups: number;
  verifiedLiveTopupsCurrentRevision: number;
  gatewayKind: MarketPaymentGatewayKind;
};

export type MarketPaymentGatewayKind = "dujiaopay" | "binance_pay" | "perpay";

export type MarketWalletPaymentMethod = {
  tokenId: string;
  chain: string;
  chainName: string;
  symbol: string;
  minConfirmations: number;
};

export type MarketWalletChannel = TopupHealth & Pick<MarketPaymentChannel, "id" | "displayName" | "gatewayKind"> & {
  /** Buyer-facing category supplied by Router; never infer it from a merchant name. */
  methodCategory: "crypto" | "binance_pay" | "alipay";
  orderMode?: MarketTopupOrderMode;
  methods?: MarketWalletPaymentMethod[];
  minTopupMinor?: number;
  maxTopupMinor?: number;
  /** Payment bounds before the maintenance fee is deducted. */
  minCreditMinor: number | null;
  maxCreditMinor: number | null;
  maintenanceFeeBps: number;
  policyVersion: number;
  channelRevision: number;
  channelSettingsVersion: number;
  /** Visible only to the Owner while the channel is in canary rollout. */
  canary?: boolean;
};

export type MarketProviderArrival = { date: string; amountUnits: string };

export type MarketProviderFinance = {
  isProvider: boolean;
  canPublishPaidOffers: boolean;
  hasFinanceActivity: boolean;
  showStartSelling: boolean;
  automaticCredit: true;
  summary: {
    grossEarnedUnits: string; commissionUnits: string; netEarnedUnits: string;
    pendingUnits: string; readyUnits: string; restrictedUnits: string; creditedUnits: string;
  };
  next: { amountUnits: string; at: string } | null;
  upcoming?: MarketProviderArrival[];
};

export type MarketProviderIncomeDayItem = {
  market: "share" | "client" | "token" | "";
  sourceId: string | null;
  label: string | null;
  kind: string;
  count: number;
  grossUnits: string;
  refundedUnits: string;
  commissionUnits: string;
  netUnits: string;
  restrictedUnits: string;
  pendingUnits: string;
  creditedUnits?: string;
  arrivals?: MarketProviderArrival[];
  unlockAt: string | null;
  state: "pending" | "restricted" | "refunded" | "credited";
};

export type MarketProviderIncomeDay = {
  day: string;
  netUnits: string;
  shareUnits: string;
  clientUnits: string;
  tokenUnits: string;
  creditedUnits: string;
  pendingUnits: string;
  restrictedUnits: string;
  arrivals?: MarketProviderArrival[];
  unlockAt: string | null;
  items: MarketProviderIncomeDayItem[];
};

export type MarketWalletRenewal = {
  id: string;
  productKind: "share" | "client_host";
  billingModel: "calendar_month";
  cyclePriceMinor: number | null;
  renewalPolicy: "manual" | "automatic";
  status: string;
  periodEnd: string | null;
  trialSecondsRemaining: number;
  nextRentalTrial?: import("./types").ClientTrialState;
};

export async function getMarketWalletRenewal(contractId: string) {
  return parseJson<MarketWalletRenewal>(
    await authFetch(`/v1/market-wallet/contracts/${encodeURIComponent(contractId)}/renewal`, { cache: "no-store" }),
  );
}

export async function updateMarketWalletRenewal(contractId: string, autoRenew: boolean, expectedPolicy: MarketWalletRenewal["renewalPolicy"], priceChange?: Pick<import("./online-client-market").ClientPriceChange, "priceMinor" | "version">, endNow?: boolean) {
  return parseJson<MarketWalletRenewal>(
    await authFetch(`/v1/market-wallet/contracts/${encodeURIComponent(contractId)}/renewal`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ autoRenew, expectedPolicy, priceChange, endNow }),
    }),
  );
}

/**
 * Switches a running Share trial between trial only (`end`: the seat returns
 * when the trial ends, no balance needed) and continuing as a paid rental
 * (`continue`: needs the first period's balance now, charged when the trial
 * ends). A shortfall fails with `MARKET_WALLET_REQUIRED`.
 */
export async function updateShareAfterTrial(contractId: string, afterTrial: "continue" | "end", expected: "continue" | "end") {
  return parseJson<import("./types").WalletLifecycle>(
    await authFetch(`/v1/market-wallet/contracts/${encodeURIComponent(contractId)}/after-trial`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ afterTrial, expected }),
    }),
  );
}

export type DisputeSide = "buyer" | "seller";
export type DisputeDecision = "refund" | "no_refund";

export type MarketServiceDispute = {
  id: string;
  contractId: string;
  serviceName: string | null;
  buyerNote: string;
  sellerNote: string;
  decisionNote: string;
  reasonCode: string;
  status: "open" | "resolved";
  resolutionCode: string | null;
  refundedUnits: string;
  refundableUnits: string;
  version: number;
  createdAt: string;
  resolvedAt: string | null;
  /** The seller took a Client back early: this dispute decides its compensation, or comes before it. */
  reclaim?: { terminationId: string; state: "deciding" | "waiting"; capUnits: string; violation: boolean; sellerNote: string } | null;
};

export type AdminServiceDispute = MarketServiceDispute & {
  buyerEmail: string | null;
  sellerEmail: string | null;
  startedAt: string;
  paidUnits: string;
  totalRefundedUnits: string;
};

export type MarketFinanceCaseSummary = {
  openCases: number;
  criticalCases: number;
  heldAccounts: number;
  siteWide: boolean;
  groups: { code: string; critical: boolean; count: number; heldAccounts: number; siteWide: boolean }[];
};

export type MarketFinanceCase = {
  critical: boolean;
  userEmails: string[];
  id: string;
  code: string;
  objectKind: string;
  objectId: string;
  status: "open" | "resolved";
  detailCode: string | null;
  createdAt: string;
  resolvedAt: string | null;
};

export type MarketFinanceTopup = {
  paymentReport?: TopupPaymentReport;
  gatewayKind?: MarketPaymentGatewayKind;
  reversedMinor?: number;
  refundRecorded?: boolean;
  correctionOrderId?: string | null;
  id: string;
  userId: string;
  channelId: string;
  merchantOrderId: string;
  gatewayOrderId: string | null;
  amountMinor: number;
  status: string;
  createdAt: string;
  updatedAt: string;
  buyerAbandonedAt: string | null;
  userEmail?: string | null;
  orderMode?: MarketTopupOrderMode;
  createLastErrorCode?: string | null;
  reconcileFailures?: number;
};

export type MarketFinanceTopupRecovery = {
  orderId: string;
  gatewayStatus: string;
  selectionDeadline: string | null;
  expiresAt: string | null;
  canRecover: boolean;
  canCancel: boolean;
  recovered: boolean;
  requiresManualReference: boolean;
  blockers: string[];
  reviewCaseCodes: string[];
};

export type MarketTopupGatewayObservation = {
  id: string;
  source: "webhook" | "reconcile" | "owner_review";
  gatewayStatus: string;
  evidenceFlags: string[];
  evidenceSha256: string;
  firstObservedAt: string;
  lastObservedAt: string;
  observationCount: number;
};

export type MarketPaymentChannelInput = {
  displayName: string;
  sortOrder: number;
  apiKeyId: string;
  apiSecret: string;
  webhookSecret?: string;
  webhookMode?: "signed" | "poll_only";
  allowedMethods: string[];
  expectedVersion?: number;
};

export async function getMarketWallet(signal?: AbortSignal) {
  return parseJson<MarketWallet>(
    await authFetch("/v1/market-wallet", { cache: "no-store", signal }),
  );
}

export async function getUpcomingCharges() {
  return parseJson<UpcomingCharges | null>(
    await authFetch("/v1/market-wallet/upcoming", { cache: "no-store" }),
  );
}

export async function getWalletStatement(month: string, signal: AbortSignal) {
  return parseJson<MarketWalletStatement>(
    await authFetch(`/v1/market-wallet/statement?${new URLSearchParams({ month })}`, { cache: "no-store", signal }),
  );
}

export async function downloadWalletStatement(month: string, locale: string, count: number) {
  const path = `/v1/market-wallet/statement.csv?${new URLSearchParams({ month, locale })}`;
  return downloadWalletCsv(path, `wallet-${month}.csv`, count);
}

export async function downloadWalletCsv(path: string, filename: string, count: number) {
  const anchor = document.createElement("a");
  anchor.download = filename;
  // Cookie sessions can stream straight through the browser download manager.
  // A bearer session needs authFetch. Never put its credentials in the URL.
  if (!authBearerHeaders().Authorization) {
    anchor.href = path;
    anchor.click();
    return;
  }
  const browser = window as Window & {
    showSaveFilePicker?: (options: { suggestedName: string }) => Promise<FileSystemFileHandle>;
  };
  const file = count > 512 && await browser.showSaveFilePicker?.({ suggestedName: anchor.download });
  const response = await authFetch(path, { cache: "no-store" });
  if (!response.ok) await parseJson(response);
  if (file && response.body) return response.body.pipeTo(await file.createWritable());
  anchor.href = URL.createObjectURL(await response.blob());
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(anchor.href), 30_000);
}

export async function getMarketProviderFinance() {
  return parseJson<MarketProviderFinance>(
    await authFetch("/v1/market-provider-finance/me", { cache: "no-store" }),
  );
}

export type MarketEarningHoldReason = "dispute" | "cleanup_uncertain" | "service_missing" | "manual" | "legacy_unknown";

export type MarketEarningHold = {
  reasonKind: MarketEarningHoldReason | string;
  reasonRef: string;
  providerUserId: string;
  lots: number;
  heldUnits: string;
  createdAt: string;
};

export type MarketProviderHold = MarketEarningHold & {
  label?: string;
  market?: "share" | "token";
  claimId?: string;
  day?: number;
  stage?: "seller" | "owner";
  deadlineMs?: number;
  problem?: Problem;
};

export async function getMarketProviderHolds() {
  return parseJson<MarketProviderHold[]>(
    await authFetch("/v1/market-provider-finance/holds", { cache: "no-store" }),
  );
}

export async function getMarketProviderIncomeDays(before?: string) {
  const query = before ? `?before=${encodeURIComponent(before)}` : "";
  return parseJson<MarketProviderIncomeDay[]>(
    await authFetch(`/v1/market-provider-finance/days${query}`, { cache: "no-store" }),
  );
}

export async function openMarketServiceDispute(contractId: string, reasonCode: string, note: string) {
  return parseJson<MarketServiceDispute>(await authFetch(
    `/v1/market-wallet/contracts/${encodeURIComponent(contractId)}/disputes`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ reasonCode, note }),
    },
  ));
}

export async function addMarketServiceDisputeNote(id: string, note: string) {
  return parseJson<MarketServiceDispute>(await authFetch(
    `/v1/market-wallet/service-disputes/${encodeURIComponent(id)}/note`, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ note }),
    },
  ));
}

export async function getMarketServiceDisputes(side: DisputeSide = "buyer") {
  return parseJson<MarketServiceDispute[]>(
    await authFetch(`/v1/market-wallet/service-disputes${side === "seller" ? "?side=seller" : ""}`, { cache: "no-store" }),
  );
}

export async function getAdminMarketServiceDisputes() {
  return parseJson<AdminServiceDispute[]>(
    await authFetch("/v1/admin/market-finance/service-disputes", { cache: "no-store" }),
  );
}

export async function resolveMarketServiceDispute(id: string, expectedVersion: number,
  resolutionCode: DisputeDecision, refundAmountMinor: number, note: string) {
  return parseJson<MarketServiceDispute>(await authFetch(
    `/v1/admin/market-finance/service-disputes/${encodeURIComponent(id)}/resolve`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ expectedVersion, resolutionCode, refundAmountMinor, note }),
    },
  ));
}

export async function getMarketWalletTransactions(cursor?: string) {
  const query = cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
  return parseJson<MarketWalletPage<MarketWalletTransaction>>(
    await authFetch(`/v1/market-wallet/transactions${query}`, { cache: "no-store" }),
  );
}

export async function getMarketWalletChannels() {
  return parseJson<MarketWalletChannel[]>(
    await authFetch("/v1/market-wallet/channels", { cache: "no-store" }),
  );
}

export async function getMarketWalletTopups(cursor?: string) {
  const query = cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
  return parseJson<MarketWalletPage<MarketWalletTopup>>(
    await authFetch(`/v1/market-wallet/topups${query}`, { cache: "no-store" }),
  );
}

export async function getMarketWalletTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}`, { cache: "no-store" }),
  );
}

export async function getMarketWalletTopupGatewayStatus(id: string) {
  return parseJson<MarketTopupGatewayStatus>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/gateway-status`, { cache: "no-store" }),
  );
}

export async function reportTopupPayment(id: string, reference: string) {
  return parseJson<MarketWalletTopup>(await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/payment-report`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ reference }),
  }));
}

export async function dismissTopupPayment(id: string, expectedCount: number) {
  return parseJson<{ closed: boolean }>(await authFetch(`/v1/admin/market-finance/topups/${encodeURIComponent(id)}/payment-not-found`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ expectedCount }),
  }));
}

export async function recheckMarketWalletTopup(id: string) {
  return parseJson<{ queued: boolean; order: MarketWalletTopup }>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/recheck`, { method: "POST" }),
  );
}

export async function stopMarketWalletTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/stop`, { method: "POST" }),
  );
}

/** "Don't pay": the server cancels at the payment provider when it can and
 * otherwise stops the order; a payment already made still credits. */
export async function closeMarketWalletTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/close`, { method: "POST" }),
  );
}

export async function cancelMarketWalletTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/cancel`, { method: "POST" }),
  );
}

export async function abandonMarketWalletTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/abandon`, { method: "POST" }),
  );
}

export async function getMarketWalletTopupPaymentInstructions(id: string) {
  return parseJson<MarketTopupPaymentInstructions>(
    await authFetch(`/v1/market-wallet/topups/${encodeURIComponent(id)}/payment-instructions`, { cache: "no-store" }),
  );
}

/** `tokenId` is required for a direct channel and must be omitted for a cashier one. */
export async function createMarketWalletTopup(channelId: string, amountMinor: number, idempotencyKey: string, quoteId: string, tokenId?: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch("/v1/market-wallet/topups", {
      method: "POST",
      headers: { "Content-Type": "application/json", "Idempotency-Key": idempotencyKey },
      body: JSON.stringify({ channelId, amountMinor, quoteId, ...(tokenId ? { tokenId } : {}) }),
    }),
  );
}

export async function getMarketFinanceReadiness() {
  return parseJson<MarketFinanceReadiness>(
    await authFetch("/v1/admin/market-finance/readiness", { cache: "no-store" }),
  );
}

export async function getMarketPaymentChannels() {
  return parseJson<MarketPaymentChannel[]>(
    await authFetch("/v1/admin/market-payment-channels", { cache: "no-store" }),
  );
}

export async function getMarketFinanceCaseSummary() {
  return parseJson<MarketFinanceCaseSummary>(
    await authFetch("/v1/admin/market-finance/cases/summary", { cache: "no-store" }),
  );
}

export async function recheckMarketFinanceCases(cursor: string | null) {
  return parseJson<{ checked: number; closed: number; nextCursor: string | null }>(
    await authFetch("/v1/admin/market-finance/cases/recheck", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ cursor }),
    }),
  );
}

export async function getMarketFinanceCases(cursor?: string, code?: string) {
  const params = new URLSearchParams();
  if (cursor) params.set("cursor", cursor);
  if (code) params.set("code", code);
  const query = params.size ? `?${params}` : "";
  return parseJson<MarketWalletPage<MarketFinanceCase>>(
    await authFetch(`/v1/admin/market-finance/cases${query}`, { cache: "no-store" }),
  );
}

export async function getMarketFinanceTopups(cursor?: string, orderId?: string) {
  const query = orderId ? `?orderId=${encodeURIComponent(orderId)}` : cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
  return parseJson<MarketWalletPage<MarketFinanceTopup>>(
    await authFetch(`/v1/admin/market-finance/topups${query}`, { cache: "no-store" }),
  );
}

export async function getMarketFinanceTopupObservations(id: string, cursor?: string) {
  const query = cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
  return parseJson<MarketWalletPage<MarketTopupGatewayObservation>>(
    await authFetch(`/v1/admin/market-finance/topups/${encodeURIComponent(id)}/observations${query}`, { cache: "no-store" }),
  );
}

export async function recoverMarketFinanceTopup(
  id: string,
  input: {
    expectedStatus: string;
    expectedUpdatedAt: string;
    gatewayOrderId?: string;
    reasonCode: string;
    manualReference?: string;
    manualConfirmed?: boolean;
    dryRun: boolean;
  },
) {
  return parseJson<MarketFinanceTopupRecovery>(
    await authFetch(`/v1/admin/market-finance/topups/${encodeURIComponent(id)}/recover`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function cancelMarketFinanceTopup(id: string) {
  return parseJson<MarketWalletTopup>(
    await authFetch(`/v1/admin/market-finance/topups/${encodeURIComponent(id)}/cancel`, { method: "POST" }),
  );
}

export async function setMarketFinanceMode(mode: MarketFinanceReadiness["mode"], expectedVersion: number) {
  return parseJson<{ mode: MarketFinanceReadiness["mode"] }>(
    await authFetch("/v1/admin/market-finance/mode", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mode, expectedVersion }),
    }),
  );
}

export async function setMarketFinancePause(
  changes: { newOrdersPaused: boolean } | { newTopupsPaused: boolean },
  expectedVersion: number,
) {
  return parseJson<{ newOrdersPaused: boolean; newTopupsPaused: boolean }>(
    await authFetch("/v1/admin/market-finance/pause", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ...changes, expectedVersion }),
    }),
  );
}

export async function createMarketPaymentChannel(input: MarketPaymentChannelInput) {
  return parseJson<MarketPaymentChannel>(
    await authFetch("/v1/admin/market-payment-channels", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function setMarketPaymentChannelEnabled(id: string, enabled: boolean, expectedVersion: number) {
  return parseJson<{ enabled: boolean }>(
    await authFetch(`/v1/admin/market-payment-channels/${encodeURIComponent(id)}/enabled`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled, expectedVersion }),
    }),
  );
}

function channelUrl(id: string, action: string) {
  return `/v1/admin/market-payment-channels/${encodeURIComponent(id)}/${action}`;
}

export async function updateMarketPaymentChannelDetails(id: string, input: {
  displayName: string; sortOrder: number; expectedVersion: number;
}) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "details"), {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
  }));
}

export async function verifyMarketPaymentChannelApi(id: string, expectedVersion: number) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "verify"), {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ expectedVersion }),
  }));
}

export async function rotateMarketPaymentChannelApi(id: string, input: {
  apiKeyId: string; apiSecret: string; expectedVersion: number;
}) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "api-credentials"), {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
  }));
}

export async function rotateMarketPaymentChannelWebhook(id: string, input: {
  webhookMode: "signed" | "poll_only"; webhookSecret?: string;
  emergencyRevokePrevious?: boolean; expectedVersion: number;
}) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "webhook-secret"), {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
  }));
}

export async function setMarketPaymentChannelArchived(id: string, archived: boolean, expectedVersion: number) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "archive"), {
    method: "PUT", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ archived, expectedVersion }),
  }));
}


export async function updateMarketPaymentChannelSettings(id: string, input: MarketPaymentChannelSettingsInput) {
  return parseJson<MarketPaymentChannel>(await authFetch(channelUrl(id, "settings"), {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
  }));
}

export async function rewrapMarketPaymentChannelSecrets() {
  return parseJson<{ rewrapped: number; keyVersion: number }>(
    await authFetch("/v1/admin/market-payment-channels/rewrap", { method: "POST" }),
  );
}

// ---------------------------------------------------------------------------
// Owner finance console

/** Owner audit reason codes: 3–64 characters of [A-Za-z0-9_-]. */
export function validMarketReasonCode(value: string) {
  return /^[A-Za-z0-9_-]{3,64}$/.test(value.trim());
}

export async function resolveMarketFinanceCase(id: string, reasonCode: string) {
  return parseJson<MarketFinanceCase>(await authFetch(
    `/v1/admin/market-finance/cases/${encodeURIComponent(id)}/resolve`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ reasonCode }),
    },
  ));
}

export type MarketFinanceOverview = {
  walletPostedUnits: string;
  walletHeldUnits: string;
  voucherOutstandingUnits?: string;
  unfulfilledUnits: string;
  providerPendingUnits: string;
  providerAvailableUnits: string;
  providerHeldUnits: string;
  buyerRefundHeldUnits: string;
  ownerLossUnits: string;
  platformCoverUnits?: string;
  estimatedGatewayCostMinor: number;
  creditedTopupMinor: number;
  grossTopupMinor: number;
  maintenanceRevenueUnits: string;
  commissionPendingUnits: string;
  commissionRevenueUnits: string;
  commissionReversedUnits: string;
  earningConvertedUnits: string;
  openCases: number;
  openCriticalCases: number;
  heldEarningLots: number;
};

export async function getMarketFinanceOverview() {
  return parseJson<MarketFinanceOverview>(
    await authFetch("/v1/admin/market-finance/overview", { cache: "no-store" }),
  );
}

export type MarketFinanceUserLookup = {
  userId: string;
  email: string;
  wallet: { assetCode: string; postedUnits: string; heldUnits: string; availableUnits: string; version: number };
  provider: { pendingUnits: string; availableUnits: string; withdrawalHeldUnits: string; convertedUnits: string };
  transactions: MarketWalletTransaction[];
  topups: MarketWalletTopup[];
  earningHolds: MarketEarningHold[];
};

export async function lookupMarketFinanceUser(email: string) {
  return parseJson<MarketFinanceUserLookup>(
    await authFetch(`/v1/admin/market-finance/users?email=${encodeURIComponent(email.trim())}`, { cache: "no-store" }),
  );
}

export async function getMarketFinanceEarningHolds() {
  return parseJson<MarketEarningHold[]>(
    await authFetch("/v1/admin/market-finance/earning-holds", { cache: "no-store" }),
  );
}

export async function placeMarketFinanceEarningHold(contractId: string, reasonCode: string) {
  return parseJson<{ held: boolean }>(await authFetch("/v1/admin/market-finance/earning-holds", {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ contractId, reasonCode }),
  }));
}

export async function releaseMarketFinanceEarningHold(input: {
  reasonKind: "manual" | "legacy_unknown"; reasonRef: string; reasonCode: string;
}) {
  return parseJson<Record<string, unknown>>(await authFetch("/v1/admin/market-finance/earning-holds/release", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
  }));
}

export type ChainDecision = "credit_received" | "credit" | "refund";

export type ChainPaymentPreview = {
  kind: "chain";
  evidence: string;
  gatewayStatus: string;
  payableAmount: string | null;
  payableTokenId: string | null;
  settledAmount: string | null;
  tokenId: string | null;
  chain: string | null;
  txHash: string | null;
  confirmations: number;
  minimum: number | null;
  blocked: "source" | "currency" | "amount" | "hash" | "confirmations" | "fee" | "independent" | "risk" | null;
  creditMinor: number;
  feeMinor: number;
  canCreditOrder: boolean;
};

export type MarketTopupManualCreditResult = ChainPaymentPreview | {
  kind: "manual";
  evidence: string;
  orderId: string;
  gatewayStatus: string;
  paidSource: string | null;
  amountMinor: number;
  creditMinor: number;
  feeMinor: number;
  tokenId: string;
  chain: string;
  txHash: string;
  credited: boolean;
};

/** Hash, evidence and reason default on the server to the gateway's recorded transfer. */
export async function manualCreditMarketFinanceTopup(id: string, input: {
  expectedUpdatedAt: string;
  expectedEvidence?: string;
  decision?: ChainDecision;
  refundReference?: string;
  txHash?: string;
  tokenId?: string;
  evidenceReference?: string;
  reasonCode?: string;
  dryRun: boolean;
}) {
  return parseJson<MarketTopupManualCreditResult>(await authFetch(
    `/v1/admin/market-finance/topups/${encodeURIComponent(id)}/manual-credit`, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
    },
  ));
}

export type MarketTopupReverseResult = {
  orderId: string;
  amountMinor: number;
  principalMinor: number;
  feeMinor: number;
  fromWalletMinor: number;
  shortfallMinor: number;
  walletVersion: number;
  reversedMinor: number;
  remainingMinor: number;
  refundRecorded: boolean;
  reversed: boolean;
};

export async function reverseMarketFinanceTopup(id: string, input: {
  amountMinor: number;
  evidenceReference: string;
  reasonCode: string;
  refundConfirmed: boolean;
  expectedWalletVersion?: number;
  expectedReversedMinor?: number;
  dryRun: boolean;
  /** Required to commit: the shortfall the dry run showed. */
  expectedShortfallMinor?: number;
}) {
  return parseJson<MarketTopupReverseResult>(await authFetch(
    `/v1/admin/market-finance/topups/${encodeURIComponent(id)}/reverse`, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(input),
    },
  ));
}

// ---------------------------------------------------------------------------
// Buyer / Provider notifications

export const MARKET_NOTIFICATION_KINDS = [
  "topup_credited_received", "topup_refunded", "topup_duplicate_payment",
  "topup_credited", "topup_closed_unpaid", "topup_review_required", "topup_payment_not_found", "topup_reversed",
  "wallet_low_runway", "renewal_upcoming_shortfall", "contract_suspended", "contract_resumed",
  "share_access_granted", "share_access_ended", "share_free_ended", "share_free_listed",
  "share_quota_low", "share_quota_exhausted",
  "share_daily_quota_low", "share_daily_quota_used",
  "chat_reply", "client_console_down", "client_console_back",
  "share_account_failed", "share_account_ok",
  "share_daily_down", "share_daily_back", "share_daily_changed", "share_daily_listing_idle", "share_daily_ending", "share_listing_expiring", "share_daily_order_failed", "share_daily_order_waiting",
  "share_daily_renewal", "share_daily_renewal_short", "share_daily_paused",
  "token_balance_low", "token_balance_out", "token_key_limit_low", "token_key_limit_used",
  "token_claim", "secret_exposed", "login_password_changed", "login_new_device", "usage_high", "token_price_blocked", "token_price_up", "token_offer_changed", "token_source_expiring",
  "token_listing_stopped", "token_listing_resumed",
  "market_maintenance", "market_sold", "seller_income_week",
  "contract_terminating_soon", "contract_terminated", "refund_status", "dispute_resolved",
  "earnings_held", "earnings_released", "earnings_converted",
  "finance_hold", "wallet_transfer_sent", "wallet_transfer_received",
  "wallet_transfer_pending", "wallet_transfer_cancelled",
  "commission_policy_changed",
  "client_termination_settled",
  "client_termination_claim",
  "client_lease_down", "client_lease_back", "client_lease_exit_free",
  "client_lease_changed", "client_lease_expiring", "client_price_increase", "client_price_changed",
  "client_ai_unreachable",
  "share_account_low", "share_account_used_up",
] as const;

export type MarketNotificationKind = (typeof MARKET_NOTIFICATION_KINDS)[number];

export type MarketNotificationPreference = {
  eventKind: MarketNotificationKind | string;
  mandatory: boolean;
  inAppOnly: boolean;
  enabled: boolean;
};

export async function getMarketNotificationPreferences() {
  return parseJson<MarketNotificationPreference[]>(
    await authFetch("/v1/market-notifications/preferences", { cache: "no-store" }),
  );
}

export async function updateMarketNotificationPreferences(updates: { eventKind: string; enabled: boolean }[]) {
  return parseJson<MarketNotificationPreference[]>(
    await authFetch("/v1/market-notifications/preferences", {
      method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(updates),
    }),
  );
}
