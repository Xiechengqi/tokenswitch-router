import { trialDuration } from "./client-checkout";
import {
  clientMarketMineHref,
  clientMarketTenantHref,
  PROVIDER_INCOME_HREF,
  shareDailyHref,
  shareMarketTenantHref,
} from "./dashboard-nav";
import type { MessageKey, MessageValues } from "./i18n";
import type { MarketWalletPage, MarketWalletTransaction, UpcomingCharge } from "./market-wallet-api";
import { formatWalletUnits, roundWalletUnits, walletTopupCheckoutHref } from "./market-wallet-money";
import { walletMessagesEn } from "./wallet-messages";

export const ledgerFilters = ["all", "token", "share", "client", "topup", "transfer", "voucher"] as const;
export type LedgerFilter = (typeof ledgerFilters)[number];
type EntryKey = Extract<keyof typeof walletMessagesEn, `walletPage.entry.${string}`>;
const shareRefundKinds = new Set(["share_down_refund", "share_unused_refund", "share_claim_refund"]);

export function ledgerEntryKey(kind: string): EntryKey {
  const key = `walletPage.entry.${kind}`;
  return Object.prototype.hasOwnProperty.call(walletMessagesEn, key)
    ? key as EntryKey
    : "walletPage.entry.other";
}

export function ledgerCategory(entry: Pick<MarketWalletTransaction, "kind" | "market">): LedgerFilter {
  if (entry.market) return entry.market;
  if (shareRefundKinds.has(entry.kind)) return "share";
  switch (entry.kind) {
    case "topup":
    case "topup_reversal":
      return "topup";
    case "voucher_issue":
    case "voucher_redeem":
      return "voucher";
    case "legacy_trade":
    case "transfer_in":
    case "transfer_out":
    case "transfer_return_in":
    case "transfer_return_out":
      return "transfer";
    default:
      return "all";
  }
}

/** The server already ordered and debited every renewal in ledger units. */
export function shortfallAfter(items: UpcomingCharge[], spend: bigint) {
  if (spend <= 0n) return;
  const item = items.find((row) => BigInt(row.remainingUnits) < spend);
  if (item) return { item, missing: (spend - BigInt(item.remainingUnits)).toString() };
}

export function ledgerHref(entry: Pick<MarketWalletTransaction, "kind" | "targetId"> & { market?: MarketWalletTransaction["market"] }) {
  const target = entry.targetId ?? undefined;
  if (shareRefundKinds.has(entry.kind)) return shareDailyHref("mine", target);
  switch (entry.kind) {
    case "topup":
      return target ? walletTopupCheckoutHref(target) : null;
    case "token_usage":
    case "token_refund":
      return "/token-market/?view=usage";
    case "token_income":
      return "/token-market/?view=selling&tab=earnings";
    case "share_payment":
    case "share_renewal":
    case "share_expand":
    case "share_whole":
    case "share_whole_renewal":
    case "share_group":
    case "share_group_renewal":
    case "share_refund":
      return shareDailyHref("mine", target);
    case "share_income":
      return shareDailyHref("selling");
    case "share_seat":
    case "share_seat_renewal":
    case "share_usage":
    case "share_addon":
    case "share_addon_refund":
    case "share_seat_refund":
      return shareMarketTenantHref(target);
    case "client_payment":
    case "client_renewal":
    case "client_usage":
    case "client_refund":
    case "client_reclaim_pay":
      return clientMarketTenantHref(target);
    case "client_compensation":
      return clientMarketMineHref();
    case "service_dispute":
      if (entry.market === "share") return shareMarketTenantHref(target);
      if (entry.market === "client") return clientMarketTenantHref(target);
      return null;
    case "share_compensation":
    case "earning_conversion":
      return PROVIDER_INCOME_HREF;
    default:
      return null;
  }
}

export function ledgerAmount(raw: string, locale: string) {
  const units = BigInt(raw);
  const incoming = units > 0n;
  const sign = incoming ? "+" : "";
  const exact = sign + formatWalletUnits(raw, "$", locale);
  const small = units !== 0n && (incoming ? units : -units) < 86_400n;
  return { incoming, exact, text: small ? exact : sign + roundWalletUnits(raw, 2) };
}

/** The year is only worth its space on a phone when it is not the current one. */
export function ledgerTime(
  entry: Pick<MarketWalletTransaction, "createdAt" | "detail">,
  locale: string,
  now = new Date(),
) {
  const day = entry.detail?.day;
  const time = new Date(day ?? entry.createdAt);
  if (Number.isNaN(time.getTime())) return day ?? entry.createdAt;
  return new Intl.DateTimeFormat(locale, {
    year: time.getUTCFullYear() === now.getUTCFullYear() ? undefined : "numeric",
    month: "short",
    day: "numeric",
    ...(day ? { timeZone: "UTC" } : { hour: "2-digit", minute: "2-digit" }),
  }).format(time);
}

export function shareRefundSubtitle(
  entry: Pick<MarketWalletTransaction, "kind" | "title" | "detail">,
  locale: string,
  t: (key: MessageKey, values?: MessageValues) => string,
) {
  if (!shareRefundKinds.has(entry.kind)) return null;
  const { day, serviceDay, downSeconds, shares, days } = entry.detail ?? {};
  const formatter = new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", timeZone: "UTC" });
  const date = (value?: string) => {
    const time = value ? Date.parse(value) : NaN;
    return Number.isFinite(time) ? formatter.format(time) : null;
  };
  const service = date(serviceDay);
  const posted = date(day);
  let name = entry.title;
  let reason: string | null = null;
  if (entry.kind === "share_down_refund") {
    const many = shares != null && Number.isSafeInteger(shares) && shares > 1;
    if (many) name = t("walletPage.shareRefund.shares", { count: shares });
    const duration = !many && downSeconds != null && Number.isSafeInteger(downSeconds) && downSeconds >= 0
      ? trialDuration(downSeconds, locale).replace(/(\d)(?=\p{Script=Han})/gu, "$1 ")
      : null;
    if (!service) reason = duration;
    else if (duration) reason = t("walletPage.shareRefund.down", { day: service, duration });
    else reason = t("walletPage.shareRefund.interruption", { day: service });
  } else if (entry.kind === "share_unused_refund") {
    if (days != null && Number.isSafeInteger(days) && days > 0) {
      reason = t(days === 1 ? "walletPage.shareRefund.unusedDay" : "walletPage.shareRefund.unusedDays", { count: days });
    }
  } else {
    reason = service && t("walletPage.shareRefund.claim", { day: service });
  }
  return [name, reason, posted && t("walletPage.shareRefund.posted", { day: posted })].filter(Boolean).join(" · ");
}

type History = MarketWalletPage<MarketWalletTransaction>;

// A later request can change both the amount and representative journal ID of
// today's bill. Replace whole days and keep older pages only if they overlap.
export function refreshLedger(current: History, fresh: History): History {
  const boundary = fresh.nextCursor;
  if (!boundary || !current.items.length || current.items[0].createdAt.slice(0, 10) < boundary
      || (current.nextCursor && current.nextCursor >= boundary)) {
    return fresh;
  }
  return {
    items: [...fresh.items, ...current.items.filter((entry) => entry.createdAt.slice(0, 10) < boundary)],
    nextCursor: current.nextCursor,
  };
}
