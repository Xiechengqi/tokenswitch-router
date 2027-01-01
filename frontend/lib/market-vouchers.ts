import { authFetch, readAuthState, type AuthState } from "@/lib/auth";
import { relativePrice } from "./market-price";
import { ServerClock } from "@/lib/server-clock";
import { ApiError, parseJson } from "@/lib/api";
import { sameLoginContext } from "@/lib/password-auth";
import type { MessageKey, MessageValues } from "./i18n";
import { money, type VoucherText } from "./voucher-text";
import { validTokenReserve, type TokenReserve } from "./market-wallet-money";

export { faceLabel, money, plainAmount, voucherReopenReason } from "./voucher-text";

const USER = "/v1/market-wallet/vouchers";
const ADMIN = "/v1/admin/market-finance/vouchers";
export const voucherFaces = [100, 1000, 2000, 5000, 10000] as const;
/** Cards one command may issue, list, move, redeem or buy (server MAX_BATCH). */
export const voucherMaxBatch = 100;
export type VoucherPolicy = {
  version: number;
  outstandingMinor: number;
  paymentMinutes: number;
  /** Allowed prices in basis points of face value. */
  minMultiplierBps: number;
  maxMultiplierBps: number;
};
/** What prices are made of now. A null rate means it is stale: CNY listings are off sale. */
export type VoucherPricing = {
  minMultiplierBps: number;
  maxMultiplierBps: number;
  usdCnyRateMicros: number | null;
};
export type VoucherAccess = {
  policy: VoucherPolicy;
  mintableUnits: string;
  tokenReserve?: TokenReserve | null;
  remainingIssueMinor: number;
  /** First views at or above this amount require a password. Older servers omit it. */
  revealFreeMinor?: number;
  outflowsOpen: boolean;
  pricing: VoucherPricing;
  /** What the caller may buy now. Missing from servers older than this field. */
  buyer?: VoucherBuyerAllowance;
};
/** Why the account may not place new orders now (`VOUCHER_BUYER_RESTRICTED`). */
export type VoucherBuyerRestriction =
  | { reason: "falsePayment"; orderId?: string | null }
  | { reason: "unpaid"; limit: number; until: string };
/**
 * The face value the caller may reserve in their next order: the per-order
 * cap less what their open orders already hold, 0 while every order slot is
 * taken or buying is restricted. Checkout also reads the listing's limits.
 */
export type VoucherBuyerAllowance = {
  availableMinor: number;
  perOrderMinor: number;
  restriction: VoucherBuyerRestriction | null;
};
export type VoucherOrderLimitReason =
  | "perOrder"
  | "openOrders"
  | "restricted"
  | "sellerExposure"
  | "noResolver"
  | "sellerOutflow"
  | "buyerIncoming"
  | "accountHold"
  | "unavailable"
  | "orderSlots"
  | "attempts";
export type VoucherCheckout = {
  maxMinor: number;
  stock: number;
  reason: VoucherOrderLimitReason;
  restriction: VoucherBuyerRestriction | null;
  openOrders: { id: string; listingId: string; state: string }[];
  exemptOrderId?: string;
};
export type VoucherCardState = "held" | "listed" | "locked" | "redeemed" | "exported";
export type Card = {
  id: string;
  batchId: string;
  faceMinor: number;
  state: VoucherCardState;
  version: number;
  frozen: number;
  listingId: string | null;
  orderId: string | null;
  exportId: string | null;
  /** The caller's own cards (`cards` view) only, below. */
  issuedAt?: string;
  /** An unused card whose code can be shown now (`revealCodes`). */
  hasCode?: boolean;
  /** First view of the current code; listing replaces the code and clears it. */
  revealedAt?: string | null;
  redeemedAt?: string | null;
  /** Another account redeemed this card's code while the caller held it. */
  redeemedByOther?: boolean;
  /** Listed or reserved cards: the price tier. */
  multiplierBps?: number | null;
  currency?: string | null;
  priceMinor?: number | null;
  effectiveBps?: number;
  /** The delivered order the caller bought it in. */
  sourceOrderId?: string | null;
  /**
   * The holder marked its code as handed to someone off the platform. Until
   * taken back (`reclaimCards`) it cannot be listed or redeemed by the holder.
   */
  handedOffAt?: string | null;
  /** An old export whose holder still needs to confirm where the code went. */
  handoffReviewAt?: string | null;
};
/** Cards the caller holds now, per face (`held`/`listed` exclude frozen;
 * `held` also excludes cards handed off, counted in `handedOff`). */
export type VoucherCardSummary = {
  faceMinor: number;
  held: number;
  handedOff: number;
  handoffReview?: number;
  listed: number;
  locked: number;
  frozen: number;
};
/** The `cards` view; the first page adds `summary`. */
export type VoucherCardPage = VoucherPage<Card> & { summary?: VoucherCardSummary[] };
/** How buyers pay a seller: one setup, copied onto every listing. */
export type VoucherPayment = {
  currency: "USD" | "CNY";
  method: string;
  instructions: string;
  qr: string | null;
};
export type VoucherPaymentProfile = VoucherPayment & {
  version: number;
  updatedAt: string;
};
/** Sales in the past 90 days. Only newSeller looks at the entire history. */
export type VoucherSellerRecord = {
  sold: number;
  buyers: number;
  releaseMinutes: number | null;
  onTimePercent: number | null;
  newSeller: boolean;
};
/** Why buyers cannot see a listing of yours; null when they can. */
export type ListingHiddenReason = "empty" | "closed" | "unverified" | "suspended" | "overdue" | "rate";
export type Listing = Pick<VoucherPayment, "currency" | "method"> & {
  id: string;
  faceMinor: number;
  /** Unit price at the live rate and effective percentage. Null while a CNY rate is stale. */
  priceMinor: number | null;
  /** The seller's price and effective price in basis points (clamped to the Owner's range). */
  multiplierBps: number;
  effectiveBps: number;
  stock: number;
  sellerTag: string;
  sellerRecord?: VoucherSellerRecord;
  version: number;
  /** In the market: the viewer's own listing (shown, never buyable). */
  mine?: boolean;
  /** Own listings only. */
  hiddenReason?: ListingHiddenReason | null;
  /** Public listings: false while the seller temporarily cannot sell (shown, not buyable). Missing means true. */
  purchasable?: boolean;
  noResolver?: boolean;
};
export type Order = {
  id: string;
  faceMinor: number;
  quantity: number;
  priceMinor: number;
  currency: string;
  /** What the price was made of; null on orders placed before rate pricing. */
  multiplierBps: number | null;
  fxRateMicros: number | null;
  method: string;
  state: string;
  deadline: string;
  createdAt: string;
  version: number;
  lateState: string | null;
  appealPending?: boolean;
  checkDueAt?: string | null;
  escalatesAt?: string | null;
  freeCancelUntil?: string;
  reopenedFrom?: string | null;
  reopenedAs?: string | null;
  reference: string;
  role: "buyer" | "seller" | "handler";
  /** Who an open order waits on; null once nothing is pending. */
  stage: VoucherOrderStage | null;
  /** Paid order left unanswered, including one that moved to a handler. */
  sellerOverdue?: boolean;
  /** Only for the buyer while waiting for an on-time seller check. */
  releaseMinutes?: number | null;
  /** An unpaid order with no dispute handler eligible to act. */
  noResolver?: boolean;
};
/**
 * - `awaiting_payment`: the buyer has to pay.
 * - `seller_check`: the buyer declared payment; the seller checks it.
 * - `seller_overdue`: the seller's check is overdue; it pauses new orders.
 * - `handler`: an independent handler decides a dispute.
 * - `late_review`: a late payment case on a closed order.
 */
export type VoucherOrderStage =
  | "awaiting_payment"
  | "seller_check"
  | "seller_overdue"
  | "handler"
  | "late_review";
export type OrderDetail = Order & {
  deposit?: boolean;
  depositedMinor?: number;
  reversalDeadline?: string | null;
  buyerRecord?: { ageDays: number; bought: number; openReversals: number };
  otherOverdue?: boolean;
  canBuyElsewhere?: boolean;
  restricted: boolean;
  instructions: string | null;
  qr: string | null;
  reopenReason?: string | null;
  missingCards?: number;
  parties?: { buyer: string; seller: string };
  history?: {
    bought: number;
    unpaid: number;
    falsePayments: number;
    sold: number;
    onTimePercent?: number;
    awardsToBuyer: number;
  };
  dispute?: VoucherDisputeDetail | null;
};
export type VoucherDisputeDetail = {
  kind: "disputed" | "escalated" | "late" | "reversed";
  openedBy: "buyer" | "seller" | "system";
  openedAt: string;
  buyer: Statement | null;
  seller: Statement | null;
  question: Statement | null;
  questionCount: number;
  decision: Statement | null;
  appeal: Statement | null;
  review: Statement | null;
  buyerDueAt: string | null;
  sellerDueAt: string | null;
};
type Statement = Pick<OrderEvent, "action" | "at" | "note">;
export type OrderEvent = {
  id: string;
  action: string;
  note: string;
  at: string;
  role: "buyer" | "seller" | "handler" | "system";
};
export type VoucherPage<T> = { items: T[]; next: string | null };
/** What anyone, signed in or not, sees of the market. */
export type PublicVoucherMarket = VoucherPage<Listing> & {
  trading: boolean;
  paymentMinutes: number;
  pricing: VoucherPricing;
};
export type Receipt = {
  id: string;
  replayed?: boolean;
  reopenReason?: string;
  creditedMinor?: number;
  /** `savePayment`: always 0 now that prices follow the currency. */
  delisted?: number;
  /** `redeemCards`: cards redeemed. */
  quantity?: number;
  /** `revealCodes`; a replayed receipt has none, so show the codes again. */
  codes?: VoucherCode[];
  /** `revealCodes`: every returned card is marked as handed off. */
  handedOff?: boolean;
  /** `listCards`: the price tiers the cards joined. */
  listings?: string[];
};
export type VoucherCode = { cardId: string; faceMinor: number; code: string };
export type Overview = {
  issuedMinor: number;
  redeemedMinor: number;
  outstandingMinor: number;
  frozenMinor: number;
  sales: { currency: string; agreedMinor: string }[];
};
export type VoucherCommand =
  /** `listMultiplierBps`: list the new cards at that price in the same step. */
  | { action: "issue"; faceMinor: number; quantity: number; listMultiplierBps?: number }
  /** Any card's code, the caller's or not; held, listed and exported cards redeem. */
  | { action: "redeemCode"; code: string }
  | { action: "redeemCards"; cardIds: string[] }
  /**
   * Unused cards only: one flip or an export. See voucherRevealReason.
   * `handOff` marks the cards as handed to someone off the platform.
   */
  | { action: "revealCodes"; cardIds: string[]; handOff?: boolean }
  | { action: "resolveHandoff"; cardIds: string[]; handedOff: boolean }
  /** Handed-off cards back into ordinary stock; listing them then voids the old code. */
  | { action: "reclaimCards"; cardIds: string[] }
  | { action: "savePayment"; version: number; payment: VoucherPayment }
  /** Unused cards go on sale at a price tier; each gets a new code. */
  | { action: "listCards"; cardIds: string[]; multiplierBps: number }
  | { action: "repriceCards"; cardIds: string[]; multiplierBps: number }
  | { action: "unlistCards"; cardIds: string[] }
  /** `priceMinor`: the unit price the buyer saw; a rate move since refuses the order. */
  | VoucherBuy
  | {
      action: "order";
      orderId: string;
      version: number;
      operation: "paid" | "cancel" | "withdraw" | "deliver" | "dispute" | "note" | "late" | "appeal"
        | "reversed" | "reversalSettled";
      note?: string;
    }
  | ({ action: "policy" } & VoucherPolicy)
  | { action: "freeze"; cardId: string; version: number; frozen: boolean; reason: string }
  | {
      action: "resolve";
      orderId: string;
      version: number;
      decision: "deliver" | "return" | "falsePayment" | "closeLate" | "clearRestriction" | "uphold"
        | "reversalConfirmed" | "reversalDismissed";
      reason: string;
    }
  | { action: "ask"; orderId: string; version: number; target: "buyer" | "seller" | "both"; question: string }
  | { action: "handler"; email: string; version: number; enabled: boolean }
  | { action: "suspend"; userId: string; version: number; suspended: boolean; reason: string };
export type VoucherBuy = {
  action: "buy";
  deposit?: boolean;
  listingId: string;
  version: number;
  quantity: number;
  priceMinor: number;
};
/** Owner-only: independent administrators allowed to resolve voucher disputes. */
export type VoucherHandler = {
  userId: string;
  email: string;
  version: number;
  enabled: boolean;
  updatedAt: string;
  isAdmin: boolean;
};
/** Owner-only: voucher sellers and anyone whose selling is suspended. */
export type VoucherSeller = {
  userId: string;
  email: string;
  version: number;
  suspended: boolean;
  reason: string | null;
  activeListings: number;
  openOrders: number;
  updatedAt: string | null;
};

const clock = new ServerClock();
export const voucherNow = () => clock.now();
const voucherId = (v: unknown): v is string => typeof v === "string" && /^[a-f0-9]{48}$/.test(v);
export function validVoucherOrderLinks(order: Pick<Order, "id" | "reopenedFrom" | "reopenedAs"> & { state?: string }) {
  // A withdrawn recovery can itself be delivered after a late payment report.
  return !!order && (!order.reopenedFrom || !order.reopenedAs ||
    (order.state === "cancelled" && order.reopenedFrom !== order.reopenedAs))
    && [order.reopenedFrom, order.reopenedAs].every(id => id == null || (voucherId(id) && id !== order.id));
}
function validReceipt(value: Receipt, command?: VoucherCommand) {
  const accountReceipt =
    (command?.action === "handler" ||
      command?.action === "suspend" ||
      command?.action === "savePayment") &&
    typeof value?.id === "string" &&
    /^[A-Za-z0-9_.@:-]{1,128}$/.test(value.id);
  if (
    !value ||
    !(accountReceipt || voucherId(value.id) || (value.id === "wallet" && (!command || command.action === "policy")))
  )
    throw new Error("Missing voucher receipt. Retry to check the transaction.");
  if (command?.action === "redeemCode" && !voucherFaces.some((face) => face === value.creditedMinor))
    throw new Error("Missing redemption amount. Retry to check the receipt.");
  if (
    command?.action === "redeemCards" &&
    (!Number.isSafeInteger(value.creditedMinor) || (value.creditedMinor ?? 0) < command.cardIds.length * voucherFaces[0])
  )
    throw new Error("Missing redemption amount. Retry to check the receipt.");
  if (
    command?.action === "revealCodes" &&
    !value.replayed &&
    (!Array.isArray(value.codes) ||
      value.codes.length !== command.cardIds.length ||
      !value.codes.every(
        (v, i) =>
          v &&
          v.cardId === command.cardIds[i] &&
          voucherFaces.some((f) => f === v.faceMinor) &&
          voucherCodePattern.test(v.code),
      ))
  )
    throw new Error("Incomplete codes. Flip the card again.");
  if (command?.action === "revealCodes" && command.handOff && !value.replayed && value.handedOff !== true)
    throw new Error("The handoff could not be confirmed. Check your cards before giving out the codes.");
  return value;
}
const buyLimitReasons = new Set<VoucherOrderLimitReason>([
  "perOrder", "openOrders", "restricted", "sellerExposure", "noResolver",
  "sellerOutflow", "buyerIncoming", "accountHold", "unavailable", "orderSlots", "attempts",
]);
export async function voucherRead<T>(
  view: string,
  query: Record<string, string> = {},
  admin = false,
  context: AuthState = readAuthState(),
): Promise<T> {
  const start = performance.now();
  const response = await authFetch(
    (admin ? ADMIN : USER) + "?" + new URLSearchParams({ view, ...query }),
    { cache: "no-store" },
    context,
  );
  clock.update(response.headers.get("x-router-server-time"), start, performance.now());
  if (!response.ok) return parseJson<T>(response);
  // Invalid or truncated success responses must never be reported as a committed write.
  const data = await response.json();
  if (!data || typeof data !== "object") throw new Error("Invalid voucher response");
  if (view === "receipt") validReceipt(data);
  if (
    view === "policy" &&
    (!Number.isSafeInteger(data.remainingIssueMinor) ||
      (data.revealFreeMinor !== undefined &&
        (!Number.isSafeInteger(data.revealFreeMinor) || data.revealFreeMinor < 0)) ||
      !data.policy ||
      !Number.isSafeInteger(data.policy.version) ||
      (data.tokenReserve != null && !validTokenReserve(data.tokenReserve)) ||
      !/^\d+$/.test(data.mintableUnits))
  )
    throw new Error("Invalid voucher settings");
  if (
    view === "buyLimit" &&
    (!Number.isSafeInteger(data.maxMinor) || data.maxMinor < 0 ||
      !Number.isSafeInteger(data.stock) || data.stock < 0 || !buyLimitReasons.has(data.reason) ||
      !Array.isArray(data.openOrders) ||
      !data.openOrders.every((o: VoucherCheckout["openOrders"][number]) =>
        voucherId(o?.id) && voucherId(o.listingId)))
  )
    throw new Error("Invalid voucher checkout");
  if (
    ["listings", "myListings", "cards", "orders", "cases", "exports", "events", "handlers", "sellers"].includes(view) &&
    (!Array.isArray(data.items) || (data.next !== null && typeof data.next !== "string"))
  )
    throw new Error("Invalid voucher page");
  if (
    view === "cards" &&
    data.summary !== undefined &&
    (!Array.isArray(data.summary) ||
      !data.summary.every((row: VoucherCardSummary) => voucherFaces.some((face) => face === row?.faceMinor)))
  )
    throw new Error("Invalid voucher inventory");
  if (
    view === "paymentProfile" &&
    (!("payment" in data) ||
      (data.payment !== null && typeof data.payment !== "object"))
  )
    throw new Error("Invalid payment setup");
  if (
    (view === "order" || view === "listing") &&
    (!voucherId(data.id) || data.id !== query.id || !Number.isSafeInteger(data.version))
  )
    throw new Error("Invalid voucher record");
  if ((view === "order" && !validVoucherOrderLinks(data)) ||
      ((view === "orders" || view === "cases") && !data.items.every(validVoucherOrderLinks)))
    throw new Error("Invalid voucher order link");
  return data as T;
}
/**
 * Listings without signing in. A signed-in caller's own listings appear marked
 * `mine`; payment accounts stay on the order. `face` is in minor units, 0 for all.
 * `id` looks up one listing: the page holds it only while buyers can see it.
 */
export async function voucherPublicListings(face = 0, before = "", id = ""): Promise<PublicVoucherMarket> {
  const query = new URLSearchParams();
  if (id) query.set("id", id);
  if (face) query.set("face", String(face));
  if (before) query.set("before", before);
  const search = query.toString();
  const response = await authFetch(`/v1/public/voucher-listings${search ? `?${search}` : ""}`, { cache: "no-store" });
  const data = await parseJson<PublicVoucherMarket>(response);
  if (
    !data ||
    !Array.isArray(data.items) ||
    (data.next !== null && typeof data.next !== "string") ||
    typeof data.trading !== "boolean" ||
    !Number.isSafeInteger(data.paymentMinutes) ||
    !data.pricing ||
    !Number.isSafeInteger(data.pricing.minMultiplierBps) ||
    !Number.isSafeInteger(data.pricing.maxMultiplierBps) ||
    (data.pricing.usdCnyRateMicros !== null && !Number.isSafeInteger(data.pricing.usdCnyRateMicros))
  )
    throw new Error("Invalid voucher page");
  return data;
}
/** The per-request limit includes repeat views. Only new codes use the 24-hour allowance. */
export function voucherRevealReason(totalMinor: number, freshMinor: number, revealFreeMinor?: number) {
  if (totalMinor >= 50_000) return "batch";
  if (freshMinor > 0 && revealFreeMinor !== undefined && freshMinor >= revealFreeMinor) return "day";
  return null;
}

/** A retry must keep the exact command, including an absent pre-upgrade flag. */
export function voucherBuyCommand(pending: VoucherBuy | null, listing: Listing, quantity: number, deposit: boolean): VoucherBuy | null {
  if (pending) return pending;
  if (listing.priceMinor === null) return null;
  return { action: "buy", listingId: listing.id, version: listing.version, quantity,
    priceMinor: listing.priceMinor, ...(deposit ? { deposit } : {}) };
}

function pendingBuySlot(actor: string, listingId: string) {
  return `walletVoucher.buy.${actor}.${listingId}`;
}
/** A reservation's original terms while its outcome is unknown. */
export function pendingVoucherBuy(actor: string, listingId: string): VoucherBuy | null {
  try {
    const stored = sessionStorage.getItem(pendingBuySlot(actor, listingId));
    if (!stored) return null;
    const command: VoucherBuy = JSON.parse(stored);
    return command?.action === "buy" && command.listingId === listingId &&
      (command.deposit === undefined || typeof command.deposit === "boolean") &&
      Number.isSafeInteger(command.version) && Number.isSafeInteger(command.priceMinor) &&
      Number.isSafeInteger(command.quantity) && command.quantity >= 1 && command.quantity <= voucherMaxBatch
      ? command : null;
  } catch {
    return null;
  }
}

export function pendingVoucherBuys(actor: string): VoucherBuy[] {
  if (!actor) return [];
  const prefix = pendingBuySlot(actor, "");
  try {
    return Object.keys(sessionStorage).flatMap((key) => {
      if (!key.startsWith(prefix)) return [];
      const listingId = key.slice(prefix.length);
      const command = voucherId(listingId) ? pendingVoucherBuy(actor, listingId) : null;
      return command ? [command] : [];
    });
  } catch {
    return [];
  }
}

async function voucherWriteRequest(actor: string, command: VoucherCommand, admin: boolean) {
  const body = JSON.stringify({ actor, command });
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(body));
  const hash = Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
  return { body, slot: ["walletVoucher", actor, admin ? "owner" : "user", hash].join(".") };
}

async function readVoucherReceipt(key: string, command: VoucherCommand, context: AuthState) {
  try {
    return validReceipt(await voucherRead<Receipt>("receipt", { id: key }, false, context), command);
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return null;
    throw error;
  }
}

export async function checkVoucherReservations(actor: string): Promise<Receipt | null> {
  const context = readAuthState();
  for (const command of pendingVoucherBuys(actor)) {
    const { slot } = await voucherWriteRequest(actor, command, false);
    const key = sessionStorage.getItem(slot);
    if (!key) continue;
    const receipt = await readVoucherReceipt(key, command, context);
    if (!receipt) continue;
    if (!sameLoginContext(context, readAuthState()))
      throw new DOMException("Sign-in session changed", "AbortError");
    sessionStorage.removeItem(slot);
    sessionStorage.removeItem(pendingBuySlot(actor, command.listingId));
    return receipt;
  }
  return null;
}

export async function voucherWrite(actor: string, command: VoucherCommand, admin = false): Promise<Receipt> {
  const context = readAuthState();
  const { body, slot } = await voucherWriteRequest(actor, command, admin);
  // The purchase terms keep a retry on its original command. Sensitive
  // commands retain only an opaque intent ID.
  const buySlot = command.action === "buy" ? pendingBuySlot(actor, command.listingId) : null;
  const pending = command.action === "buy" ? pendingVoucherBuy(actor, command.listingId) : null;
  if (pending && JSON.stringify(pending) !== JSON.stringify(command))
    throw new Error("Check the previous reservation before changing its terms.");
  const clear = () => {
    sessionStorage.removeItem(slot);
    if (buySlot) sessionStorage.removeItem(buySlot);
  };
  const prior = sessionStorage.getItem(slot);
  const key = prior || crypto.randomUUID();
  if (prior) {
    const receipt = await readVoucherReceipt(key, command, context);
    if (receipt) {
      clear();
      return receipt;
    }
  }
  sessionStorage.setItem(slot, key);
  if (buySlot) sessionStorage.setItem(buySlot, JSON.stringify(command));
  const response = await authFetch(
    (admin ? ADMIN : USER) + "/actions",
    {
      method: "POST",
      cache: "no-store",
      headers: { "Content-Type": "application/json", "Idempotency-Key": key },
      body,
    },
    context,
  );
  if ([400, 401, 403, 404, 409, 410, 422, 429].includes(response.status)) clear();
  const result = validReceipt(await parseJson<Receipt>(response), command);
  clear();
  return result;
}
/** How much of the wallet one face can turn into cards. */
export function issueCapacity(access: Pick<VoucherAccess, "mintableUnits" | "remainingIssueMinor" | "outflowsOpen" | "tokenReserve">) {
  const available = Number(BigInt(access.mintableUnits) / 86400n);
  const budget = Math.min(available, access.remainingIssueMinor);
  return {
    available,
    tokenReserve: available < access.remainingIssueMinor ? access.tokenReserve : undefined,
    /** What can be issued now: the wallet or the outstanding card limit. */
    budget,
    belowMinimum: budget < voucherFaces[0],
    canSell: access.outflowsOpen && budget >= voucherFaces[0],
    max: (face: number) => Math.min(voucherMaxBatch, Math.floor(budget / face)),
  };
}

export const voucherDefaultMultiplierBps = 10_000;
export const voucherPercent = (bps: number) => String(bps / 100);
export const voucherPercentRange = (min: number, max: number) =>
  voucherPercent(min) + "%" + (min === max ? "" : "–" + voucherPercent(max) + "%");

/** The server accepts whole percentages of face value, in steps of 100 bps. */
export function parseVoucherPercent(value: string, range?: Pick<VoucherPricing, "minMultiplierBps" | "maxMultiplierBps">) {
  const text = value.replace(/\s/g, "").replaceAll("。", ".");
  if (!/^\d+(?:\.0*)?$/.test(text)) return null;
  const bps = Number(text) * 100;
  if (bps < 100 || bps > 100_000) return null;
  return range && (bps < range.minMultiplierBps || bps > range.maxMultiplierBps) ? null : bps;
}

type Translate = (key: MessageKey, values?: MessageValues) => string;

function releaseTime(minutes: number, t: Translate) {
  return minutes < 1
    ? t("walletVoucher.seller.underMinute")
    : t("walletVoucher.seller.minutes", { minutes: Math.round(minutes) });
}

export function voucherSellerText(record: VoucherSellerRecord, t: Translate) {
  const { sold, buyers, releaseMinutes, onTimePercent, newSeller } = record;
  const orders = t(sold === 1 ? "walletVoucher.seller.order" : "walletVoucher.seller.orders", { count: sold });
  const customers = t(buyers === 1 ? "walletVoucher.seller.buyer" : "walletVoucher.seller.buyers", { count: buyers });
  const delivery = releaseMinutes === null ? null
    : t("walletVoucher.seller.delivery", { time: releaseTime(releaseMinutes, t) });
  const low = onTimePercent !== null && onTimePercent < 90;
  const onTime = onTimePercent === null ? null : t("walletVoucher.seller.onTime", {
    // Keep a result just below the warning threshold from reading as 90%.
    percent: low && onTimePercent >= 89.5 ? "<90" : Math.round(onTimePercent),
  });
  const summary = [t("walletVoucher.seller.period"), orders, customers, delivery, onTime].filter(Boolean).join(" · ");
  return {
    sales: newSeller ? t("walletVoucher.seller.new") : orders,
    delivery,
    warning: low ? onTime : null,
    checkout: newSeller ? t("walletVoucher.seller.advice") : summary,
    inventory: newSeller ? t("walletVoucher.seller.firstSales") : summary,
  };
}

export function voucherSellerWait(order: Pick<Order, "role" | "stage" | "sellerOverdue" | "releaseMinutes">, t: Translate) {
  if (order.role !== "buyer" || order.stage !== "seller_check" || order.sellerOverdue || order.releaseMinutes == null) return null;
  return t("walletVoucher.seller.wait", { time: releaseTime(order.releaseMinutes, t) });
}

export function voucherOrderNext(
  order: Pick<OrderDetail, "role" | "stage" | "checkDueAt" | "escalatesAt" | "otherOverdue" | "canBuyElsewhere" | "sellerOverdue">,
  wait: string | null, t: VoucherText,
) {
  if (order.role === "handler") return null;
  const buyer = order.role === "buyer";
  const resume = order.otherOverdue
    ? t("Your listings are paused until you handle all overdue orders.", "你的挂售已暂停接新单，处理完逾期订单后恢复。")
    : t("Your listings are paused until this order is resolved.", "你的挂售已暂停接新单，处理这一单后恢复。");
  const more = buyer && order.canBuyElsewhere
    ? t(" This order doesn’t use your slot. You can buy from another seller.", "这一单不占名额，你可以先找别的卖家买。") : "";
  if (order.stage === "handler") {
    return [
      !buyer && order.sellerOverdue && resume,
      t("An independent handler is reviewing the order. You’ll be notified of the decision.", "独立处理人正在核对，结果会通知你。"),
      buyer && t("The vouchers stay locked and the seller can’t take them back.", "卡密在裁决前一直锁住，卖家拿不走。"),
      t("You can add evidence.", "需要时可以补充凭据。"),
    ].filter(Boolean).join(t(" ", "")) + more;
  }
  if (order.stage === "seller_overdue" && order.escalatesAt) {
    if (!buyer) return resume;
    const at = new Date(order.escalatesAt).toLocaleString();
    return t(`The seller missed the deadline and can’t take new orders. Open a dispute now for independent review, or the order will go to a handler automatically at ${at}.`,
      `卖家超时没处理，已暂停接新单。可以现在发起争议，由独立处理人核对。不操作的话，${at} 自动转交。`) + more;
  }
  if (order.stage !== "seller_check" || !order.checkDueAt) return null;
  const by = new Date(order.checkDueAt).toLocaleString();
  return buyer
    ? t(`The seller should check the payment by ${by}. Your vouchers are locked.`, `等卖家核对收款，${by} 前应处理。卡密已锁住。`) + (wait ? t(" ", "") + wait : "")
    : t(`Check the payment by ${by} or your listings will stop taking orders.`, `请在 ${by} 前处理，否则你的挂售会暂停接新单。`);
}

/** What to write before opening a dispute: inside the field, and beside the button it unlocks. */
export function voucherEvidenceHint(buyer: boolean, t: VoucherText) {
  return buyer
    ? {
        field: t("Payment time and last digits of the transaction ID", "付款时间和流水尾号"),
        button: t("Enter the payment time and last digits of the transaction ID above first.", "先在上面写付款时间和流水尾号"),
      }
    : {
        field: t("For example, the payment hasn’t arrived or the amount is wrong", "例如没收到款，或金额不对"),
        button: t("Describe the problem above first.", "先在上面写明情况"),
      };
}

export function voucherWithdrawal(
  order: Pick<Order, "role" | "state" | "reopenedFrom" | "checkDueAt" | "freeCancelUntil">,
  now: number, t: VoucherText,
) {
  if (order.role !== "buyer" || order.state !== "paid" || !order.checkDueAt || !order.freeCancelUntil) return null;
  const counts = now > Date.parse(order.freeCancelUntil) && now < Date.parse(order.checkDueAt);
  return {
    trigger: t("I didn’t pay or I got a refund", "没转账，或卖家已退款"),
    confirm: t("Withdraw payment report", "撤回付款声明"),
    warning: t("Only withdraw if you never sent the money or the refund is already in your account. This ends the order and returns the vouchers to the seller. It won’t refund your payment.",
      "只有没转账，或钱已经退回到你账上，才撤回。撤回后卡密还给卖家，这一单结束。撤回不会退款。"),
    recorded: counts || Boolean(order.reopenedFrom),
    record: order.reopenedFrom
      ? t("Only the original unpaid order will count again.", "只重新计算原单的未付款记录，不会多记一次。")
      : counts ? t("This counts as one unpaid order.", "这次会记一次未付款。")
        : t("This won’t count as an unpaid order.", "这次不记未付款。"),
  };
}

export function voucherRecovery(
  order: Pick<OrderDetail, "role" | "state" | "lateState" | "deadline" | "reopenedAs" | "reopenReason" | "missingCards">,
  now: number,
) {
  if (order.reopenedAs || !["expired", "cancelled"].includes(order.state)) return null;
  if (order.role === "seller" && order.lateState === "open") {
    const missing = order.missingCards;
    const reason = missing === 0 ? order.reopenReason : missing ? "stock" : "unavailable";
    return { operation: "deliver" as const, reason, missing };
  }
  if (order.role !== "buyer" || order.lateState) return null;
  const reason = order.state === "cancelled" ? "cancelled"
    : now > Date.parse(order.deadline) + 86_400_000 ? "tooLate" : order.reopenReason;
  return { operation: reason ? "late" as const : "paid" as const, reason };
}

export function voucherPrice(bps: number, t: VoucherText) {
  return relativePrice(bps * 100, (zh, en) => t(en, zh), "face");
}

export function voucherPriceLine(bps: number, rate: number | null, t: VoucherText) {
  const price = bps === voucherDefaultMultiplierBps ? t("Face value", "按面额") : voucherPrice(bps, t);
  if (rate !== null) return t("USD/CNY ", "汇率 ") + rateText(rate) + " · " + price;
  if (bps === voucherDefaultMultiplierBps) return price;
  return t(bps < voucherDefaultMultiplierBps ? "Face value, " + price : price, "面额 " + price);
}

/** `7.2000`: the USD/CNY rate a price was made with. */
export function rateText(micros: number) {
  return (micros / 1_000_000).toFixed(4);
}
/**
 * The unit price the server charges: the face value, at the live rate in CNY,
 * at the percentage clamped to the Owner's range, rounded half up, at least
 * one minor unit. Null for CNY while the rate is stale.
 */
export function voucherUnitPrice(faceMinor: number, currency: string, bps: number, pricing: VoucherPricing) {
  const rate = currency === "USD" ? 1_000_000 : currency === "CNY" ? pricing.usdCnyRateMicros : null;
  if (rate === null) return null;
  const effective = Math.min(Math.max(bps, pricing.minMultiplierBps), Math.max(pricing.maxMultiplierBps, pricing.minMultiplierBps));
  const scale = 10_000_000_000n;
  const minor = (BigInt(faceMinor) * BigInt(rate) * BigInt(effective) + scale / 2n) / scale;
  return Math.max(1, Number(minor));
}
/** Only a confirmed empty history starts the guide. Older servers omit hasCards. */
export function voucherSellerStep(hasCards: boolean | undefined, hasOrders: boolean | undefined, hasPayment: boolean) {
  if (hasCards !== false || hasOrders !== false) return null;
  return hasPayment ? 1 : 0;
}

/** A $1 card at face value, or the nearest price the current range allows. */
export function voucherSellQuote(pricing: VoucherPricing, locale: string) {
  const { minMultiplierBps: min, maxMultiplierBps: max } = pricing;
  const zh = locale === "zh-CN";
  const label = (bps: number) => voucherPrice(bps, (en, cn) => zh ? cn : en);
  const bps = Math.min(max, Math.max(min, voucherDefaultMultiplierBps));
  const currency = pricing.usdCnyRateMicros ? "CNY" : "USD";
  const amount = money(voucherUnitPrice(100, currency, bps, pricing)!, currency);
  const range = min === max ? label(min) : `${label(min)}${zh ? "至" : " to "}${label(max)}`;
  return { price: label(bps), amount, range };
}

/** A current card code: 8 letters and digits without 0 O o 1 l I; case matters. */
export const voucherCodePattern = /^[2-9A-HJ-NP-Za-km-np-z]{8}$/;
const legacyCodePattern = /^VC-[A-F0-9]{48}$/i;
/**
 * A pasted code as the server reads it: spaces dropped; a legacy `VC-` code
 * is not case-sensitive and goes upper case. Current codes keep their case.
 */
export function normalizeVoucherCode(input: string) {
  const code = input.replace(/\s+/g, "");
  return legacyCodePattern.test(code) ? code.toUpperCase() : code;
}
/** Whether a normalized code has the shape of a current or legacy code. */
export function isVoucherCode(code: string) {
  return voucherCodePattern.test(code) || legacyCodePattern.test(code);
}
/** Codes per redeem submit: each is its own command, so a paste stays bounded. */
export const VOUCHER_CODES_PER_SUBMIT = 20;
/** What separates codes in a paste: whitespace, commas and semicolons. */
export const VOUCHER_CODE_SEPARATOR = /[\s,;，；]+/;
/**
 * The codes in a piece of text, in order. Cards show a code as `AbCd 2345`,
 * so two 4-character halves that make a code join up again; everything else
 * splits at whitespace, commas and semicolons. Case is kept for current
 * codes; duplicates are left in (see `parseVoucherCodes`).
 */
export function splitVoucherCodes(text: string) {
  const parts = text.split(VOUCHER_CODE_SEPARATOR).map(normalizeVoucherCode).filter(Boolean);
  const out: string[] = [];
  for (let i = 0; i < parts.length; i++) {
    const pair = parts[i] + (parts[i + 1] ?? "");
    if (parts[i].length === 4 && parts[i + 1]?.length === 4 && voucherCodePattern.test(pair)) {
      out.push(pair);
      i++;
    } else out.push(parts[i]);
  }
  return out;
}
/** Codes in a paste, without duplicates. `invalid` is the first one not shaped like a code. */
export function parseVoucherCodes(text: string) {
  const codes = [...new Set(splitVoucherCodes(text))];
  return { codes, invalid: codes.find((code) => !isVoucherCode(code)) };
}
/** Saves text as a file (codes as TXT or JSON); nothing is kept in the browser. */
export function downloadText(name: string, text: string, type = "text/plain") {
  const url = URL.createObjectURL(new Blob([text], { type: `${type};charset=utf-8` }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
/**
 * What binds the number of cards one order may take:
 * - `batch`: the per-command maximum (`voucherMaxBatch`);
 * - `stock`: the cards left in the listing;
 * - `perOrder`: the account's per-order face-value cap;
 * - `openOrders`: the account's open orders already hold part of its cap,
 *   or every order slot is taken;
 * - `restricted`: buying is paused (`VoucherBuyerAllowance.restriction`).
 */
export type VoucherBuyLimitReason = "batch" | "stock" | "checking" | VoucherOrderLimitReason;
export function voucherCheckoutOrders(checkout: VoucherCheckout | null, listingId: string, max: number, t: VoucherText, refusedOrder?: string) {
  const restricted = checkout?.restriction;
  const id = restricted?.reason === "falsePayment" ? restricted.orderId : refusedOrder;
  if (voucherId(id)) {
    return { reason: "", links: [{ id, label: t("View decision", "查看裁决订单") }] };
  }
  const blocked = checkout?.reason === "openOrders" && max < 1;
  const orders = checkout?.openOrders ?? [];
  const links = blocked
    ? [...orders].sort((a, b) => Number(b.state === "paid") - Number(a.state === "paid"))
    : orders.filter(o => o.listingId === listingId);
  const cause = blocked ? links.find(o => o.id !== checkout.exemptOrderId)?.state : null;
  const reason = cause === "paid"
    ? t("An order is waiting for the seller to deliver. You can buy again when it ends.", "有一笔订单在等卖家交卡，结束前不能再买。")
    : cause === "disputed"
      ? t("An order is with an independent handler. You can buy again when it ends.", "有一笔订单在等独立处理人，结束前不能再买。")
      : t("Your open orders already use your purchase limit. Pay or cancel an order to buy more.", "未完成的订单已占满购入额度。付款完成或取消订单后可再买。");
  return { reason, links: links.slice(0, 3).map(o => ({
    id: o.id,
    label: blocked ? t("View order", "查看订单")
      : o.state === "awaiting_payment" ? t("Open unpaid order", "查看本挂售的待付款订单")
        : t("Open existing order", "查看本挂售的进行中订单"),
  })) };
}
/**
 * The most cards one order may take after the listing's allowance is known.
 */
export function buyQuantityLimit(
  faceMinor: number,
  stock: number,
  allowance?: Pick<VoucherCheckout, "maxMinor" | "reason"> | null,
): { max: number; reason: VoucherBuyLimitReason } {
  if (!allowance) return { max: 0, reason: "checking" };
  const left = Math.max(0, Math.floor(stock));
  const cap = Math.min(left, voucherMaxBatch);
  const available = faceMinor > 0 ? Math.floor(Math.max(0, allowance.maxMinor) / faceMinor) : 0;
  if (available <= cap) return { max: available, reason: allowance.reason };
  return left <= voucherMaxBatch ? { max: cap, reason: "stock" } : { max: cap, reason: "batch" };
}
/** Stages in which an order still waits on someone. */
export const voucherOpenStages: readonly VoucherOrderStage[] = [
  "awaiting_payment",
  "seller_check",
  "seller_overdue",
  "handler",
  "late_review",
];
/** Whether an order still waits on someone (any open stage). */
export function voucherOrderOpen(order: Pick<Order, "stage" | "reopenedAs">) {
  return !order.reopenedAs && order.stage !== null && voucherOpenStages.includes(order.stage);
}
/**
 * The group an order sits in on the caller's order list; null for the rest.
 * - `pay`: the caller bought it and has to pay;
 * - `check`: the caller sold it and has to check the payment (`overdue` too);
 * - `handler`: an independent handler can decide a dispute;
 * - `late`: a late payment is being checked.
 */
export type VoucherOrderLane = "pay" | "check" | "handler" | "late";
export function voucherOrderLane(order: Pick<Order, "role" | "stage" | "reopenedAs">): VoucherOrderLane | null {
  if (order.reopenedAs) return null;
  switch (order.stage) {
    case "awaiting_payment":
      return order.role === "buyer" ? "pay" : null;
    case "seller_check":
    case "seller_overdue":
      return order.role === "seller" ? "check" : null;
    case "handler":
      return "handler";
    case "late_review":
      return "late";
    default:
      return null;
  }
}
/**
 * For a tab badge: how many orders on a page wait on the caller as `role`
 * (a buyer's unpaid ones, a seller's payments to check, overdue included;
 * handler disputes are not the seller's to act on), how many of those are
 * overdue, and whether any order is still open.
 */
export type VoucherWaiting = { waiting: number; overdue: number; open: boolean };
export function voucherWaiting(items: readonly Pick<Order, "role" | "stage" | "sellerOverdue">[], role: "buyer" | "seller"): VoucherWaiting {
  const lane = role === "buyer" ? "pay" : "check";
  const mine = items.filter((o) => o.role === role && voucherOrderLane(o) === lane);
  return {
    waiting: mine.length,
    overdue: role === "seller"
      ? items.filter((o) => o.role === "seller" && (o.sellerOverdue ?? o.stage === "seller_overdue")).length
      : 0,
    open: items.some(voucherOrderOpen),
  };
}
