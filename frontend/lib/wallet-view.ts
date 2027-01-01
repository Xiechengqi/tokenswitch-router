import type { MarketWallet, MarketWalletTopup } from "@/lib/market-wallet-api";

export type TopupStatus = Pick<MarketWalletTopup, "id" | "status">
  & Partial<Pick<MarketWalletTopup, "buyerView" | "buyerAbandonedAt">>;

/** A top-up that still needs the buyer or is still being confirmed. Stopped
 * top-ups stay out of the way: a late payment still credits on its own. */
export function isOpenTopup(order: TopupStatus) {
  const state = order.buyerView?.state;
  if (state) return state === "awaiting_payment" || (state === "confirming" && !order.buyerAbandonedAt);
  return !["credited", "expired", "cancelled"].includes(order.status) && !order.buyerAbandonedAt;
}

/** The gateway never confirmed this top-up, so there is no address to pay yet. */
export function isUncreatedTopup(order: Pick<MarketWalletTopup, "status">) {
  return order.status === "create_unknown";
}

/** Dollars and cents from ledger units (86,400 per cent), for an amount field. */
export function unitsToDollarInput(raw: string) {
  let units = 0n;
  try { units = BigInt(raw); } catch { /* invalid input is zero */ }
  const cents = units / 86_400n;
  return `${cents / 100n}.${(cents % 100n).toString().padStart(2, "0")}`;
}

export function financeHoldKey(hold: MarketWallet["financeHold"]) {
  if (!hold) return null;
  if (hold.siteWide) return "marketWallet.hold.siteWide";
  return hold.earningsOnly ? "marketWallet.hold.earnings" : "marketWallet.hold.account";
}

export function walletTaskTab(task: string | null) {
  if (task === "transfer") return "send";
  return task === "sell" || task === "redeem" ? task : null;
}

export function upcomingStatus(firstShortfallMs: number | null) {
  if (firstShortfallMs != null) return { key: "marketWallet.upcoming.short", showTopup: true } as const;
  return { key: "marketWallet.upcoming.covered", showTopup: false } as const;
}
