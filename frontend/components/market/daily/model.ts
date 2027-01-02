/* Types of `/v1/share-daily` and the arithmetic the pages repeat locally so a
 * price moves with the finger. The server prices every order again. */
import { resourceRateInput } from "../../../lib/resource-prices";
import { actual, honest, type Burn } from "../actual-price";
import { modelName } from "../token/model-groups";
import type { TokenPause } from "../token/common";
import type { Feedback } from "../claims";
import type { Spare } from "./spare";
import type { MessageKey, MessageValues } from "@/lib/i18n";
import type { CustomSource, PublicProviderIdentity } from "@/lib/types";
import type { SellerContact } from "@/lib/seller-contact";

export const DAY = 86_400_000;
export const HOUR = 3_600_000;
export const STEP = 5;
export const PERIOD = 30;
export type Term = 7 | typeof PERIOD;
/** A whole Share is stored as one part of this size, so every rule about money
 * holds for it as well. Nobody ever sees the figure. */
export const WHOLE = 10;
/** Ledger units for one dollar of daily quota at a rate of 0.001, per day. */
const UNITS = 8_640n;
const DOLLAR = 8_640_000n;

export type Words = (zh: string, en: string) => string;
export type Policy = {
  version: number;
  salesEnabled: boolean;
  minDailyUsd: number;
  maxBuyers: number;
  maxParallel: number;
  outageMinutes: number;
  outageFailures: number;
  trialUsdMicros: number;
  trialHours: number;
};
/** What the account behind a Share can roughly serve. A hint for the seller. */
export type Capacity = { dailyUsd: number; windowDays: number; usedMilli: number; observedMs: number };
export type SellerProfile = {
  id: string;
  displayName: string;
  official: boolean;
  rankPosition?: number;
  rankedCount?: number;
};

/** Only the published count can tell us whether a position has a comparison. */
export function rankComparison(rankedCount?: number) {
  return {
    single: rankedCount === 1,
    total: rankedCount != null && rankedCount >= 2 ? rankedCount : undefined,
  };
}

export type SellerRecord = {
  sellingDays: number | null;
  deliveredDays: number;
  renewals: { completed: number; renewed: number; percent: number | null; sellerStopped: number } | null;
  claims: { pending: boolean } | {
    total: number;
    sellerRefunds: number;
    adminRefunds: number;
    timeouts: number;
    rejected: number;
    medianResponseMs: number | null;
  };
};

export function forcedRefundCount(claims: SellerRecord["claims"]) {
  return "total" in claims ? claims.adminRefunds + claims.timeouts : undefined;
}

export function forcedRefundText(
  count: number | undefined,
  t: (key: MessageKey, values?: MessageValues) => string,
  section: "shareMarket.record" | "providerStanding" = "shareMarket.record",
) {
  if (count == null || count <= 0) return null;
  return t(`${section}.${count === 1 ? "oneRefund" : "refunds"}`, { count });
}

export type Speed = {
  model: string | null;
  firstMsP50: number | null;
  tokensPerSecP50: number | null;
  successMilli: number | null;
  samples: number;
  timingSamples?: number;
  slow: boolean;
};
export type Offered = {
  speed?: Speed | null;
  officialLimits?: OfficialLimits | null;
  outageResetMs?: number | null;
  maintenance?: import("@/lib/market-maintenance").Maintenance | null;
  shareName: string | null;
  appType: string;
  providerType: string;
  providerIdentity: PublicProviderIdentity | null;
  subscriptionLevel: string | null;
  models: string[];
  /** The one model answering everything when the Share fixes it, else null. */
  fixedModel: string | null;
  /** Set when the seller typed the address themselves. */
  source?: CustomSource | null;
};
export type DailyAccess =
  | { status: "apply" | "denied" }
  | { status: "requested"; id: string; revision: number };

/** One row of the shop. */
export type Item = Offered & {
  hourlyModels?: string[];
  creditsUsedUp?: boolean;
  webSearchPricePicos?: string | null;
  sellerRecord?: SellerRecord;
  sellerProfile?: SellerProfile;
  allowSevenDays: boolean;
  usageComparison?: import("../usage-comparison").UsageComparison | null;
  burnMilli?: Burn;
  id: string;
  totalDailyUsd: number;
  availableDailyUsd: number;
  soldParts: number[];
  minDailyUsd: number;
  rateMilli: number;
  /** Rented out as one, without a daily quota. */
  whole: boolean;
  capacity: Capacity | null;
  /** Days in the last 90 on which the seller used rented accounts privately. */
  privateDays: number;
  /** Physical Share limit before the platform cap. */
  shareParallel?: number | null;
  maxParallel: number | null;
  maxBuyers: number;
  /** Thousandths of watched time in the last seven days, null below one hour. */
  uptimeMilli: number | null;
  watchedMs?: number;
  uptimeDays: (number | null)[];
  steady: boolean;
  answered?: boolean;
  access?: DailyAccess;
  blockedReason: string | null;
  trial: boolean;
  own: boolean;
  subscriptionId: string | null;
};
export type Hourly = { model: string; usdPerHour: number };
export type Usual = { usedPicos: string[]; dailyUsd: number | null };
export type Catalog = { rentalsPaused?: boolean; policy: Policy; items: Item[]; hourly?: Hourly[] };
export type Funding = { availableUnits: string; requiredUnits: string; shortfallUnits: string };
export type Quote = {
  officialLimits?: OfficialLimits | null;
  webSearchPricePicos?: string | null;
  maintenance?: import("@/lib/market-maintenance").Maintenance | null;
  sellerRecord?: SellerRecord;
  service?: Pick<Offered, "providerIdentity" | "subscriptionLevel" | "fixedModel" | "source">;
  id: string;
  dailyUsd: number;
  totalDailyUsd: number;
  rateMilli: number;
  firstDay: number;
  days: number;
  amountUnits: string;
  parallelLimit: number | null;
  minParallel?: number | null;
  expiresMs: number;
  funding: Funding;
  /** Only when switching: what the old subscription gives back. */
  refundUnits?: string;
  speed?: Speed | null;
};
/** One of the provider's own limits. */
export type Window = { name: string; usedMilli: number; resetsAtMs: number | null };
export type OfficialLimits = {
  /** For a warning the first window is the one behind the forecast. */
  windows: Window[];
  state: "ok" | "tight" | "full";
  runsOutMs: number | null;
  observedMs: number;
};
/** What else runs on a rented account. */
export type Rental = {
  today: {
    selfPicos: string;
    selfRequests: number;
    renterPicos: string;
    renterRequests: number;
    windows: Window[];
    receivedMs: number;
  } | null;
  allowancePicos: string;
  violations: { day: number; source: string; gapMilli: number | null }[];
};
export type RenewalSummary = {
  totalUnits: string;
  clientUnits?: string;
  availableUnits: string;
  firstShortfallMs: number | null;
  /** Renewals that already stopped for lack of money; a top-up pays them first. */
  pausedCount?: number;
  pausedUnits?: string;
  shortfallUnits: string;
};
type Overflow = { revision: number; outage?: boolean; account?: boolean; accountLimited?: boolean; accountUnavailable?: boolean; limitUsd?: number; spentUnits?: string; exhausted?: boolean; outOfBalance?: boolean };
type RecentUsage = { days: number; peakPicos: string; usedPicos: string[] };
type QuotaFit = Pick<RecentUsage, "days" | "peakPicos"> &
  ({ unused: true } | { unused: false; dailyUsd: number; savingUnits: string });
export type ServiceChange = { before: string; after: string } & (
  | { kind: "provider" | "plan" | "model" | "removed" }
  | { kind: "answered"; count: number }
);
export type Subscription = Offered & {
  ownLimits?: number;
  seller?: SellerContact & { sellerProfile?: SellerProfile };
  allowWebSearch?: boolean;
  /** Null while the seller's account cannot search. */
  webSearchPricePicos?: string | null;
  latestClaim?: Claim | null;
  id: string;
  periodSeq: number;
  periodDays: Term;
  nextPeriodDays: Term;
  allowSevenDays: boolean;
  recentUsage?: RecentUsage | null;
  fit?: QuotaFit | null;
  overflow?: Overflow | null;
  everUsed?: boolean;
  sampleModel?: string | null;
  kind: "trial" | "paid";
  status: "pending" | "active" | "renewing" | "closing" | "ended";
  revision: number;
  offerId: string;
  shareId: string;
  currentDailyUsd: number;
  nextDailyUsd: number;
  nextMinDailyUsd: number;
  lockedRateMilli: number | null;
  whole: boolean;
  account: Rental | null;
  capacity: Capacity | null;
  parallelLimit: number | null;
  minParallel?: number | null;
  queueToday?: { queued: number; longestMs: number; missed: number } | null;
  periodStartMs: number | null;
  periodEndMs: number | null;
  resetsAtMs: number;
  usedTodayPicos: string | null;
  refundedUnits: string;
  renewal: {
    allowWebSearch?: boolean;
    rateMilli: number;
    priced: boolean;
    amountUnits: string;
    needsConfirmation: boolean;
    termChanged: boolean;
    confirmed: boolean;
    declined: boolean;
    deadlineMs: number | null;
    shortfallUnits?: string;
    waitingReason?: "balance" | "finance_hold" | "unavailable" | null;
  } | null;
  pending: {
    expand: boolean;
    scheduled: boolean;
    dailyUsd: number;
    firstDay: number;
    amountUnits: string;
  } | null;
  expansion: { availableDailyUsd: number; rateMilli: number; days: number } | null;
  outage: boolean;
  outageReason?: "account" | "quota" | "offline" | "platform" | null;
  outageSinceMs?: number | null;
  exit: { allowed: boolean; reason: "outage" | "private_use" | "downgraded" | ServiceChange["kind"] | null; changes?: ServiceChange[]; continuousMs: number; weekMs: number; requiredMs: number } | null;
  trialEndsMs: number | null;
  endReason: string | null;
  createdMs: number;
  buyerEmail?: string;
};
export type Claim = Feedback & {
  id: string;
  day: number;
  reason: string;
  openedMs: number;
  resolution: "refund" | "reject" | null;
  note: string | null;
  resolvedMs: number | null;
};
export type SettledDay = {
  day: number;
  feeUnits: string;
  refundUnits: string;
  coverUnits?: string;
  downSeconds: number;
  quotaUsd: number;
  settledUsedPicos: string | null;
  claimable: boolean;
  claimableUntilMs: number;
  disputed: boolean;
  claimRefunded: boolean;
};
export type Detail = Subscription & {
  lots: {
    id: string;
    kind: "base" | "expand";
    dailyUsd: number;
    rateMilli: number;
    firstDay: number;
    days: number;
    appliedMs: number | null;
    amountUnits: string;
    status: string;
    failure: string | null;
    createdMs: number;
  }[];
  days: SettledDay[];
  usage: { day: number; usedPicos: string; selfPicos?: string; hasRequests: boolean }[];
  outages: { startedMs: number; endedMs: number | null; reason: string }[];
  claims: Claim[];
};
export type Terms = { totalDailyUsd: number; minDailyUsd: number; rateMilli: number; trialEnabled: boolean; allowSevenDays?: boolean; allowWebSearch?: boolean; whole: boolean };
export type ListingReason =
  | { kind: "unsteady"; uptimeMilli: number }
  | { kind: "usage"; rateMilli: number; actualRateMilli: number }
  | { kind: "price"; cheapestRateMilli: number; monthlyGainUnits: string; renewalLossUnits: string; renewingBuyers: number; worth: boolean }
  | { kind: "minimum"; minDailyUsd: number; medianDailyUsd: number }
  | { kind: "noTrial" };
export type ListingAdvice = { idleDays: number; everSold: boolean; rank: number; peers: number; reasons: ListingReason[] };
export type ListingEdit = Partial<Pick<Terms, "totalDailyUsd" | "rateMilli" | "minDailyUsd" | "trialEnabled">>;
export type SellerSubscription = Omit<Subscription, "seller" | "outageReason"> & {
  outageReason?: string | null;
  usage?: { avgPicos: string; days: number; idleDays: number };
};
export type DepartedBuyer = {
  id: string;
  buyerEmail: string;
  dailyUsd: number | null;
  whole: boolean;
  startedMs: number;
  endedMs: number;
  reason: string | null;
  cause?: string;
  downMs?: number;
  window?: "week" | "continuous";
  platform?: boolean;
  platformMs?: number;
  earnedUnits: string;
  refundedUnits: string;
  settling: boolean;
};
type OfferLoad = {
  todayPicos: string;
  avgPicos: string;
  peakPicos: string;
  days: number;
  account: { shares: number; soldDailyUsd: number; listedDailyUsd: number; peakPicos: string };
  advice: { kind: "full" | "over" } | { kind: "room"; addDailyUsd: number } | null;
};
/** When the account plan or the Share itself ends. Sellers only. */
export type Ending = { kind: "account" | "share"; atMs: number };

export type Offer = Offered &
  Terms & {
    webSearch?: SearchSupport;
    id: string;
    shareId: string;
    status: "active" | "paused" | "closed";
    revision: number;
    soldDailyUsd: number;
    pressure?: { missed: number; sold: number; total: number | null } | null;
    soldParts: number[];
    availableDailyUsd: number;
    buyers: number;
    capacity: Capacity | null;
    uptimeMilli: number | null;
    watchedMs?: number;
    steady?: boolean;
    rentedUntilMs?: number | null;
    subscriptionIds?: string[];
    departed30d?: number;
    departedIds?: string[];
    departed?: DepartedBuyer[];
    departedTotal?: number;
    failures?: { code: "429" | "5xx"; count: number }[];
    ownLimits?: number;
    outage: boolean;
    outageReason?: string | null;
    outageSinceMs?: number | null;
    restoreByMs?: number;
    closeReason?: string;
    affectedBuyers?: number;
    ending?: (Ending & { buyers: number; lastEndMs: number }) | null;
    orderWaiting?: { count: number; amountUnits: string; deadlineMs: number | null } | null;
    orderFailure?: { atMs: number; reason: "client_refused" | "client_silent" | "start_unavailable"; amountUnits: string } | null;
    refundedUnits: string;
    creditedUnits: string;
    escrowUnits: string;
    coverUnits?: string;
    advice?: ListingAdvice | null;
    load?: OfferLoad | null;
    contentImpact?: { changes: ServiceChange[]; buyers: number; exitAtMs: number | null; refundUnits: string } | null;
    commissionBps?: number;
    subscriptions?: SellerSubscription[];
  };
export type SearchSupport = { pricePicos: string | null; reason: "client_upgrade_required" | "unsupported" | null };

export function searchTerms(price: string | null | undefined, whole: boolean, w: Words) {
  if (!price) return w("不支持联网搜索。不含生图。", "No web search or image generation.");
  const usd = "$" + resourceRateInput(price, 1n);
  return whole
    ? w(`支持联网搜索，每次按 ${usd} 计入用量。不含生图。`, `Web search counts as ${usd} per search in usage. No image generation.`)
    : w(`联网搜索：支持，每次从额度扣 ${usd}。不含生图。`, `Web search costs ${usd} per search from your quota. No image generation.`);
}

/** What a buyer's own card says about search. */
export function searchStatus(s: { allowWebSearch?: boolean; webSearchPricePicos?: string | null }, w: Words) {
  if (!s.allowWebSearch) return w("不支持联网搜索", "No web search");
  if (!s.webSearchPricePicos) return w("联网搜索暂不可用", "Web search is unavailable right now");
  const usd = "$" + resourceRateInput(s.webSearchPricePicos, 1n);
  return w(`可联网搜索，每次 ${usd}`, `Web search included, ${usd} each`);
}

export function searchHint(support: SearchSupport | undefined, whole: boolean, w: Words) {
  if (!support || support.reason === "client_upgrade_required") return w("请先升级 Client。", "Update your Client first.");
  if (!support.pricePicos) return w("这类账号暂不支持联网搜索。", "Web search is unavailable for this account.");
  const usd = "$" + resourceRateInput(support.pricePicos, 1n);
  return whole
    ? w(`用你的账号搜索，每次按 ${usd} 计入用量。`, `Searches use your account and count as ${usd} each in usage.`)
    : w(`用你的账号搜索，每次从买家额度扣 ${usd}。`, `Searches use your account and cost ${usd} each from the buyer’s quota.`);
}

export type Candidate = Offered & {
  webSearch?: SearchSupport;
  shareId: string;
  clientListed: boolean;
  offerId: string | null;
  capacity: Capacity | null;
  spare?: Spare | null;
  /** The group plan this Share could deliver, if any. */
  plan: string | null;
  blockedReason: string | null;
  /** The same question for renting all of it out. */
  wholeBlockedReason: string | null;
  currentIssue: string | null;
  creditsUsedUp?: boolean;
  ending?: Ending | null;
  pricedModels: string[];
};

export type Plan = { id: string; subscriptionLevel: string; appType: string; category: string };
/** Buyers who reserved money for a subscription the seller buys once enough of
 * them have come. */
export type Pool = {
  sellerRecord?: SellerRecord;
  sellerProfile?: SellerProfile;
  id: string;
  plan: string;
  subscriptionLevel: string;
  appType: string;
  category: string;
  totalDailyUsd: number;
  minDailyUsd: number;
  rateMilli: number;
  targetDailyUsd: number;
  soldParts: number[];
  availableDailyUsd: number;
  maxBuyers: number;
  status: "open" | "reached" | "bound" | "failed";
  closesMs: number;
  bindByMs: number | null;
  endReason: "target_missed" | "cancelled" | "not_delivered" | "gave_up" | null;
  endedMs: number | null;
  createdMs: number;
  /** How the seller's earlier groups went once their target was met. */
  deliveredBefore: number;
  missedBefore: number;
  access?: DailyAccess;
  blockedReason: string | null;
  own: boolean;
  member: { dailyUsd: number; amountUnits: string; status: "held" | "released" | "bound"; subscriptionId: string | null } | null;
};
export type Pools = { policy: Policy; plans: Plan[]; maxCloseDays: number; deliverHours: number; blockedUntilMs: number | null; items: Pool[] };

export const joined = (pool: Pool) => pool.member?.status === "held";
export const runningPool = (pool: Pool) => pool.status === "open" || pool.status === "reached";
export const poolDeadline = (pool: Pool) => pool.status === "reached" ? pool.bindByMs! : pool.closesMs;
export const booked = (pool: Pool) => pool.totalDailyUsd - pool.availableDailyUsd;
export const missingQuota = (pool: Pool) => Math.max(0, pool.targetDailyUsd - booked(pool));
/** Why nobody else can join, or null. */
export function poolFull(pool: Pool) {
  if (pool.soldParts.length >= pool.maxBuyers) return "buyers_full";
  return choices(pool).length ? null : "sold_out";
}
/** What concerns the viewer first, then what they can join, then the past. */
export function poolSections(items: Pool[], target?: string) {
  const running = items.filter((pool) => runningPool(pool) && pool.id !== target);
  const linked = items.filter((pool) => runningPool(pool) && pool.id === target);
  const involved = (pool: Pool) => pool.own || joined(pool);
  return {
    linked,
    gone: !!target && !linked.length,
    urgent: running.filter((pool) => pool.own && pool.status === "reached"),
    mine: running.filter((pool) => involved(pool) && !(pool.own && pool.status === "reached")),
    open: running.filter((pool) => !involved(pool)),
    past: items.filter((pool) => !runningPool(pool)),
  };
}
/** The smallest purchase with which the target can always be met. */
export const poolMinimum = (target: number, buyers: number) => Math.ceil(target / buyers / STEP) * STEP;

export const dayFee = (daily: number, rate: number) => BigInt(daily) * BigInt(rate) * UNITS;
export const cost = (daily: number, rate: number, days = PERIOD) => dayFee(daily, rate) * BigInt(days);

/** Same per-day commission and next-period eligibility as listing_advice::price. */
export function renewalLoss(offer: Pick<Offer, "whole" | "rateMilli" | "commissionBps" | "subscriptions"> | undefined, rate: number | null) {
  if (!offer || offer.whole || rate === null || rate >= offer.rateMilli || offer.commissionBps == null) return;
  const bps = BigInt(offer.commissionBps);
  const income = (daily: number, price: number) => {
    const fee = dayFee(daily, price);
    return (fee - fee * bps / 10_000n) * BigInt(PERIOD);
  };
  let count = 0, loss = 0n;
  for (const s of offer.subscriptions ?? []) {
    const r = s.renewal;
    if (s.kind !== "paid" || s.status !== "active" || !s.nextDailyUsd || !r || r.declined || r.priced ||
      (!r.confirmed && (s.exit?.changes?.length || offer.rateMilli > (s.lockedRateMilli ?? offer.rateMilli)))) continue;
    count++;
    loss += income(s.nextDailyUsd, offer.rateMilli) - income(s.nextDailyUsd, rate);
  }
  if (count) return { count, loss };
}

/** What a period costs is always whole cents. A day can cost less than one. */
export function money(units: bigint | string | number) {
  const value = BigInt(units);
  const size = value < 0n ? -value : value;
  const sign = value < 0n ? "−" : "";
  if (size >= DOLLAR || size === 0n) {
    const cents = (size * 100n) / DOLLAR;
    return `${sign}$${(cents / 100n).toLocaleString("en-US")}.${String(cents % 100n).padStart(2, "0")}`;
  }
  const mills = (size * 1000n) / DOLLAR;
  if (!mills) return `${sign}<$0.001`;
  return `${sign}$0.${String(mills).padStart(3, "0").replace(/0$/, "")}`;
}

/** Whole cents in the same dollar format as ledger-unit amounts. */
export const moneyCents = (cents: number) => money(BigInt(cents) * (DOLLAR / 100n));

/** What someone still has to pay, rounded up to a cent: `money` rounds down, so
 * a price less a refund would come out a cent short of its own line items. */
export const charge = (units: bigint) => money(units <= 0n ? 0n : ((units * 100n + DOLLAR - 1n) / DOLLAR) * (DOLLAR / 100n));

/** Quota used, in dollars with two decimals. */
export const used = (picos: string | null | undefined) => Number(BigInt(picos ?? 0) / 10_000_000_000n) / 100;

export function usageText(picos: string | null) {
  const amount = used(picos);
  if (!amount && BigInt(picos ?? 0) > 0n) return "<$0.01";
  return `$${amount.toLocaleString("en-US", { minimumFractionDigits: amount % 1 ? 2 : 0 })}`;
}

export function sellerLoad({ load, whole, totalDailyUsd, status }: Pick<Offer, "load" | "whole" | "totalDailyUsd" | "status">) {
  if (!load || whole) return null;
  const { advice } = load;
  return {
    ...load,
    peakUsd: load.days ? used(load.peakPicos) : 0,
    pause: advice?.kind === "full" && status === "active",
    prefill: advice?.kind === "room" && status !== "closed" ? { totalDailyUsd: totalDailyUsd + advice.addDailyUsd } : undefined,
  };
}

export function buyerUsage({ usage, kind, usedTodayPicos }: Pick<SellerSubscription, "usage" | "kind" | "usedTodayPicos">) {
  return {
    average: usage?.days ? usageText(usage.avgPicos) : "—",
    today: usageText(usedTodayPicos),
    idleDays: kind === "paid" && usage && usage.idleDays >= 3 ? usage.idleDays : 0,
  };
}

const PICOS_PER_USD = 1_000_000_000_000n;
export type DailyQuotaState = "normal" | "low" | "exhausted";
export function outageDefault(saved: Overflow, reason: "outage" | "account" = "outage") {
  return !saved.limitUsd || saved[reason] === true;
}

export function continuationReason(s: Subscription) {
  if (s.overflow?.accountLimited || s.overflow?.accountUnavailable) return "account";
  if (s.outage && s.outageReason === "offline") return "outage";
}

/** A warning names exactly the permissions its button grants. */
export function enableContinuation(s: Subscription) {
  const reason = continuationReason(s);
  return {
    outage: reason !== "account" || !!s.overflow?.outage,
    account: reason !== "outage" || !!s.overflow?.account,
  };
}

/** Agreed to for outages, or already spending because today's quota is gone. */
export function coversOutage(s: Subscription) {
  const reason = continuationReason(s);
  return !!s.overflow?.limitUsd && !!reason && (!!s.overflow[reason] || dailyQuotaState(s.usedTodayPicos, s.currentDailyUsd) === "exhausted");
}

export function outageContinuation(s: Subscription, halt: ReturnType<typeof overflowHalt>) {
  if (s.kind !== "paid" || s.status !== "active" || s.whole || !s.overflow) return;
  if (continuationReason(s)) return coversOutage(s) ? halt ?? "running" : "off";
  if (s.overflow.limitUsd && (!s.overflow.outage || !s.overflow.account)) return "prompt";
}

export function overflowLimit(value: string) {
  return /^[1-9]\d{0,7}$/.test(value) && Number(value) <= 10_000_000 ? Number(value) : null;
}

type Sold = { model: string; price: unknown; available: number; busy: number };
/** Models of a Share that no Token Market supplier serves now. Unknown until the catalog is read. */
export function unsoldModels(models: string[], sold: Sold[] | undefined) {
  return sold ? models.filter((name) => !sold.some((m) => m.model === name && m.price && (m.available || m.busy))) : [];
}

/** The cheapest price of each model that a supplier serves now, for the models of a Share. */
export function overflowPrices(models: string[], sold: (Sold & { coefficientPpm: number })[] = []) {
  return models.flatMap((model) => {
    const open = sold.filter((m) => m.model === model && m.price && (m.available || m.busy)).map((m) => m.coefficientPpm);
    return open.length ? [{ model, ppm: Math.min(...open) }] : [];
  });
}

/** Why pay-as-you-go would refuse the next request, or null when it would pay. */
export function overflowHalt(overflow: Overflow | null | undefined, models: string[], unsold: string[], tokenPaused?: TokenPause | null) {
  if (!overflow?.limitUsd) return null;
  if (tokenPaused) return tokenPaused;
  if (overflow.exhausted) return "limit" as const;
  if (overflow.outOfBalance) return "balance" as const;
  return models.length && unsold.length === models.length ? ("unsold" as const) : null;
}

/** Today's integer quota position, independent of optional Token purchases. */
export function dailyQuotaState(usedPicos: string | null | undefined, quotaUsd: number): DailyQuotaState {
  if (!Number.isSafeInteger(quotaUsd) || quotaUsd <= 0) return "normal";
  let spent = 0n;
  try {
    spent = BigInt(usedPicos ?? "0");
  } catch {
    spent = 0n;
  }
  const quota = BigInt(quotaUsd) * PICOS_PER_USD;
  if (spent >= quota) return "exhausted";
  return spent >= (quota * 4n) / 5n ? "low" : "normal";
}

/** Immediate growth is offered only while the seller has a sellable piece of a remaining day. */
export function canExpand(s: Pick<Subscription, "expansion">) {
  return !!s.expansion && s.expansion.availableDailyUsd >= STEP && s.expansion.days >= 1;
}

/** Double today's quota where possible, never past what the seller can add. */
export function suggestedDailyUsd(s: Pick<Subscription, "currentDailyUsd" | "expansion">) {
  if (!canExpand(s)) return s.currentDailyUsd;
  const room = s.expansion?.availableDailyUsd ?? 0;
  const wanted = Math.min(s.currentDailyUsd * 2, s.currentDailyUsd + room);
  return Math.max(s.currentDailyUsd, Math.floor(wanted / STEP) * STEP);
}

/** Even a resolved latest claim can have older claims still waiting for a reply. */
export function subscriptionDetailPath(s: Pick<Subscription, "id" | "latestClaim">, expanded: boolean) {
  return expanded || s.latestClaim ? "me/subscriptions/" + s.id : null;
}

export const fitKey = (s: Pick<Subscription, "id" | "periodSeq">) => `share-daily-fit:${s.id}:${s.periodSeq}`;

export function cardFit(s: Subscription, quota: DailyQuotaState) {
  if (quota !== "normal" || s.outage || s.pending || s.exit?.allowed || s.renewal?.needsConfirmation ||
      s.renewal?.declined || s.nextDailyUsd <= 0 || BigInt(s.renewal?.shortfallUnits ?? 0) > 0n) return null;
  return s.fit;
}

/** A notice never supplies the amount. Only prefill a still-current suggestion. */
export function adjustPrefill(s: Subscription, quota: DailyQuotaState, adjust: string) {
  if (adjust === "1" && quota !== "normal" && !s.pending && canExpand(s)) return suggestedDailyUsd(s);
  const fit = cardFit(s, quota);
  if (adjust === "fit" && fit && !fit.unused) return fit.dailyUsd;
}

export function shortDays(recent: Subscription["recentUsage"] | Usual, dailyUsd: number) {
  if (!recent || dailyUsd <= 0) return 0;
  const limit = BigInt(dailyUsd) * PICOS_PER_USD;
  return recent.usedPicos.filter((used) => BigInt(used) > limit).length;
}

export const parallel = (daily: number, max: number) => Math.min(max, 4 + Math.floor(Math.max(0, daily - 15) / 15));

export function parallelRange(item: Item, daily: number) {
  const max = parallel(daily, item.maxParallel ?? 10);
  const total = item.shareParallel ?? 0;
  const sold = item.soldParts.reduce((sum, n) => sum + n, daily);
  const min = total > 0 ? Math.min(max, Math.max(1, Math.floor((total * daily) / sold))) : max;
  return { max, min };
}

/** Catalog items already carry the effective minimum and buyer limit. Seller
 * offers carry the original minimum and get the site rules separately. */
export function newBuyerQuota(
  stock: Pick<Offer, "whole" | "minDailyUsd" | "availableDailyUsd" | "soldParts"> & { maxBuyers?: number },
  policy?: Pick<Policy, "minDailyUsd" | "maxBuyers">,
) {
  const { whole, availableDailyUsd, soldParts } = stock;
  const minDailyUsd = whole || !policy ? stock.minDailyUsd : Math.max(stock.minDailyUsd, policy.minDailyUsd);
  const limit = policy?.maxBuyers ?? stock.maxBuyers;
  const blockedReason = limit != null && soldParts.length >= limit ? "buyers_full"
    : availableDailyUsd < minDailyUsd ? "sold_out" : null;
  const leftoverReason = !whole && availableDailyUsd > 0 ? blockedReason : null;
  return { minDailyUsd, siteMinDailyUsd: policy?.minDailyUsd, availableDailyUsd, blockedReason, leftoverReason } as const;
}

/** Every amount that can be bought without leaving less than the minimum. */
export function choices({ minDailyUsd: min, availableDailyUsd: left }: Pick<Item, "minDailyUsd" | "availableDailyUsd">) {
  const out: number[] = [];
  for (let daily = min; daily <= left; daily += STEP) if (daily === left || left - daily >= min) out.push(daily);
  return out;
}
export const nearest = (options: number[], wanted: number) =>
  options.reduce<number | undefined>(
    (best, value) => (best === undefined || Math.abs(value - wanted) < Math.abs(best - wanted) ? value : best),
    undefined,
  );

/** Reasons that depend on the amount are decided here, so typing another
 * amount never waits for the server. */
const BY_AMOUNT = new Set(["buyers_full", "sold_out", "below_minimum", "not_enough", "remainder"]);
export function refusal(item: Item, wanted: number) {
  if (item.blockedReason && !BY_AMOUNT.has(item.blockedReason)) return item.blockedReason;
  const { minDailyUsd: min, availableDailyUsd: left, blockedReason } = newBuyerQuota(item);
  if (blockedReason) return blockedReason;
  if (wanted < min) return "below_minimum";
  if (wanted > left) return "not_enough";
  if (left !== wanted && left - wanted < min) return "remainder";
  return null;
}

/** A whole Share is priced by the day in cents, which makes steps of 30 cents. */
export const MONTH_USD_MAX = 300;
export const monthPrice = (rate: number) => (rate * PERIOD) / 100;
export function rateOfMonth(text: string) {
  if (!/^\d{1,3}(\.\d{0,2})?$/.test(text)) return null;
  const rate = Math.round((Number(text) * 100) / PERIOD);
  return rate >= 1 && Number(text) <= MONTH_USD_MAX ? rate : null;
}
/** The price as a share of the official one, for a renter who uses it all. */
export const valueRate = (rate: number, capacity: Capacity) => Math.max(1, Math.round((WHOLE * rate) / capacity.dailyUsd));
/** The limit that keeps the account closed the longest, if one does. */
export const usedUp = (windows: Window[], now: number) =>
  windows
    .filter((window) => window.usedMilli >= 980 && (window.resetsAtMs ?? Infinity) > now)
    .sort((a, b) => (b.resetsAtMs ?? 0) - (a.resetsAtMs ?? 0))[0];

export type Sort = "price" | "uptime" | "left" | "first";
/** Cheapest first, but what breaks down often comes last whatever it costs. */
export function sorted(items: Item[], by: Sort) {
  const rate = actualRate;
  const up = (item: Item) => item.uptimeMilli ?? -1;
  // Older Routers have no observation length. Keep their measured rates together.
  const tier = (item: Item) => item.uptimeMilli === null ? 2 : (item.watchedMs ?? DAY) < DAY ? 1 : 0;
  if (by === "first") {
    const first = (item: Item) => item.speed?.firstMsP50 ?? Infinity;
    return [...items].sort((a, b) => first(a) - first(b) || rate(a) - rate(b));
  }
  return [...items].sort((a, b) =>
    by === "price"
      ? Number(b.steady) - Number(a.steady) || rate(a) - rate(b) || up(b) - up(a)
      : by === "uptime"
        ? tier(a) - tier(b) || up(b) - up(a) || rate(a) - rate(b)
        : b.availableDailyUsd - a.availableDailyUsd || rate(a) - rate(b),
  );
}
/** What the shop compares: the list price times the usage finding. */
export const actualRate = (item: Pick<Item, "rateMilli" | "burnMilli">) => actual(item.rateMilli, item.burnMilli);
/** Whose price may count as the lowest, as `views::comparable` on the Router:
 * without a usage finding and not often down, unless that leaves nobody. */
export function comparable<T extends Pick<Item, "burnMilli" | "steady">>(items: T[]) {
  const kept = honest(items);
  const steady = kept.filter((item) => item.steady);
  return steady.length ? steady : kept;
}
/** The cheapest offers of those, or none when there is nothing to compare. */
export function cheapest<T extends Pick<Item, "burnMilli" | "steady" | "rateMilli">>(items: T[]) {
  const pool = comparable(items);
  const low = Math.min(...pool.map(actualRate));
  return pool.filter((item) => actualRate(item) === low);
}

/** Whoever bought an official source is not sent to one nobody can confirm. */
const others = (items: Item[], from: Subscription) =>
  items.filter((item) => (!item.source?.custom || from.source?.custom) && item.whole === from.whole && item.appType === from.appType && item.id !== from.offerId && !item.own && !item.subscriptionId);
/** The closest amount somebody else can offer when nobody has the wanted one. */
export const nearestReplacement = (items: Item[], from: Subscription, wanted: number) =>
  nearest(others(items, from).flatMap((item) => choices(item).filter((daily) => refusal(item, daily) === null)), wanted);

/** Where a buyer could go instead: the same kind of agent, or the setup would
 * no longer work, and the same product first. */
export function replacements(items: Item[], from: Subscription, wanted: number) {
  const open = honest(others(items, from).filter((item) => refusal(item, wanted) === null));
  const same = (item: Item) => family(item) === family(from);
  return [...sorted(open.filter(same), "price"), ...sorted(open.filter((item) => !same(item)), "price")];
}

/** Buyers look for the product, not for the company behind it. */
const PRODUCT: Partial<Record<string, string>> = { anthropic: "Claude", openai: "ChatGPT", xai: "Grok", google: "Gemini" };
type Branded = Pick<Offered, "providerIdentity" | "providerType">;
export const family = ({ providerIdentity: identity, providerType }: Branded) =>
  identity && identity.category !== "unknown" ? identity.category : providerType;
export const familyName = (offered: Branded, label?: string) =>
  PRODUCT[family(offered)] ?? label ?? offered.providerIdentity?.displayName ?? offered.providerType;

/** The display name of a family key alone, for places without an item at
 * hand (alert conditions): the product name, then a category label. */
export const familyKeyName = (key: string, label?: string) => PRODUCT[key] ?? label ?? key;

/** The four majors the provider filter always carries, in fixed order. */
export const MAJOR_FAMILIES = ["anthropic", "openai", "google", "xai"] as const;

/** Which families the provider filter shows, in order: the four majors first
 * whether or not anything is listed in them, then other families that have
 * listings in catalog order, then pinned families without any listing. An
 * empty family stays clickable — a total stockout is exactly when the filter
 * and its alert matter most. */
export function filterFamilies(listedKeys: readonly string[], pinned: readonly string[]): string[] {
  const out: string[] = [...MAJOR_FAMILIES];
  for (const key of [...listedKeys, ...pinned]) {
    if (key && !out.includes(key)) out.push(key);
  }
  return out;
}

/** The family the shop ends up filtering by. A linked or clicked choice
 * keeps its shelf selected even when nothing is listed in it; a merely
 * remembered choice is a convenience and falls back to everything rather
 * than opening on an empty page. */
export function selectedFamily(choice: { value: string; pinned: boolean }, listedKeys: readonly string[]): string {
  if (!choice.value) return "";
  if (choice.pinned) return choice.value;
  return listedKeys.includes(choice.value) ? choice.value : "";
}

/** `claude_max_20x` and `Claude Max 20x` are the same plan. A bare `plus`
 * needs the product's name in front. What a seller typed is never the name. */
export function planName(
  offered: Pick<Offered, "providerIdentity" | "subscriptionLevel" | "providerType"> & Partial<Pick<Offered, "source" | "fixedModel">>,
  w: Words,
) {
  if (offered.source?.custom)
    return [w("自定义来源", "Custom source"), offered.fixedModel && modelName(offered.fixedModel)].filter(Boolean).join(" · ");
  const level = offered.subscriptionLevel?.trim();
  if (!level) {
    const named = offered.providerIdentity;
    return named && named.category !== "unknown" ? named.displayName : offered.providerType;
  }
  const product = PRODUCT[family(offered)];
  if (/[A-Z ]/.test(level)) return !product || level.toLowerCase().includes(product.toLowerCase()) ? level : `${product} ${level}`;
  const words = level
    .split(/[_-]+/)
    .filter(Boolean)
    .map((word) => (/^\d/.test(word) ? word : word[0].toUpperCase() + word.slice(1)));
  return words.length > 1 ? words.join(" ") : `${familyName(offered)} ${words[0]}`;
}

/** What is down right now first, the rest in the order it came. */
export const downFirst = <T extends { outage: boolean }>(list: T[]) => [...list].sort((a, b) => Number(b.outage) - Number(a.outage));

/** After relisting, buyers is Share-wide but subscriptionIds is per listing. */
export function listedOffers<T extends Pick<Offer, "status" | "buyers" | "outage" | "subscriptionIds" | "closeReason"> & { shareId?: string }>(items: T[], linked?: T) {
  const listed = new Set(items.filter(o => o.status !== "closed").map(o => o.shareId));
  return downFirst(items.filter(o => o.status !== "closed" || (o.subscriptionIds?.length ?? o.buyers) > 0 || o === linked
    || (o.closeReason === "client_gone" && !listed.has(o.shareId))));
}

export const closedWithBuyers = (w: Words) => w("已下架，还有买家", "Closed, still used");

export function offerStatus(o: Pick<Offer, "status" | "buyers" | "outage" | "whole">, w: Words, compact = false) {
  if (o.status === "closed") return { tone: "idle", label: compact ? w("已下架", "Closed") : closedWithBuyers(w) } as const;
  if (o.status === "paused") return { tone: "warn", label: w("已暂停", "Paused") } as const;
  if (o.outage) return { tone: "danger", label: w("中断中", "Down") } as const;
  if (o.whole && o.buyers) return { tone: "ok", label: w("已整租出去", "Rented") } as const;
  return { tone: "ok", label: o.whole ? w("整租待租", "For rent") : w("在售", "On sale") } as const;
}

export const paidBuyers = (items: SellerSubscription[]) => items.filter((s) => s.kind === "paid" && s.status !== "ended");

export function quotaSize(whole: boolean, dailyUsd: number, w: Words) {
  return whole ? w("整租", "Whole") : `$${dailyUsd}${w("/天", "/day")}`;
}

export function waitingStart(s: Pick<Subscription, "kind" | "status" | "pending" | "outage">, now: number) {
  const p = s.pending;
  return s.outage && s.kind === "paid" && s.status === "pending" && p?.scheduled && !p.expand && p.firstDay * DAY <= now ? p : null;
}

// Buyers see "platform", sellers see the raw reasons from src/share_daily/outage.rs.
const PLATFORM_REASONS = ["platform", "router_gap", "router_restart", "router_entry"];
export const isPlatformOutage = (reason?: string | null) => PLATFORM_REASONS.includes(reason ?? "");

export function currentQuota(s: SellerSubscription, whole: boolean, w: Words, day: (ms: number) => string, now = Date.now()) {
  if (s.status === "pending") {
    if (waitingStart(s, now)) return isPlatformOutage(s.outageReason)
      ? w("平台恢复后开始", "Starts when the platform resumes")
      : w("等你恢复后开始", "Starts when you restore service");
    if (!s.pending?.scheduled || s.pending.firstDay * DAY <= now) return w("开通中", "Starting");
    const start = day(s.pending.firstDay * DAY);
    return w(`${start}起 `, `From ${start}: `) + quotaSize(whole, s.pending.dailyUsd, w);
  }
  if (s.status === "renewing") return w("等待续订", "Waiting");
  if (s.status === "closing") return w("正在结束", "Ending");
  return quotaSize(whole, s.currentDailyUsd, w);
}

export function nextQuota(s: SellerSubscription, whole: boolean, w: Words) {
  if (s.status === "pending") return { text: "—" };
  if (!s.nextDailyUsd || s.renewal?.declined || s.status === "closing") return { text: w("不续订", "Ends") };
  return { text: quotaSize(whole, s.nextDailyUsd, w), pending: s.renewal?.needsConfirmation && !s.renewal.confirmed };
}

/** Settlement shows the longest downtime of any lot covering this day. */
export function downOn(outages: Detail["outages"], lots: Pick<Detail["lots"][number], "firstDay" | "days" | "appliedMs">[], day: number, now: number) {
  const to = Math.min((day + 1) * DAY, now);
  let from = to;
  for (const lot of lots) {
    if (lot.appliedMs != null && lot.firstDay <= day && day < lot.firstDay + lot.days)
      from = Math.min(from, Math.max(day * DAY, lot.appliedMs));
  }
  return outages.reduce(
    (sum, o) => sum + Math.max(0, Math.min(o.endedMs ?? now, to) - Math.max(o.startedMs, from)),
    0,
  );
}

export function duration(ms: number, w: Words) {
  const minutes = Math.max(0, Math.round(ms / 60_000));
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  if (!hours) return w(`${rest} 分钟`, `${rest} min`);
  return rest ? w(`${hours} 小时 ${rest} 分`, `${hours} h ${rest} min`) : w(`${hours} 小时`, `${hours} h`);
}
/** Longer than two days nobody counts minutes. */
export function remaining(ms: number, w: Words) {
  if (ms < 2 * DAY) return duration(ms, w);
  const hours = Math.floor(ms / HOUR);
  const rest = hours % 24;
  const days = Math.floor(hours / 24);
  return rest ? w(`${days} 天 ${rest} 小时`, `${days} d ${rest} h`) : w(`${days} 天`, `${days} days`);
}
export const percent = (milli: number) => (milli / 10).toFixed(1) + "%";
export const nextReset = (now: number) => (Math.floor(now / DAY) + 1) * DAY;
