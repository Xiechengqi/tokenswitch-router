import type { MessageKey, MessageValues } from "@/lib/i18n";
import { formatUsdMoney } from "@/lib/market-money";
import type { ClientPriceChange, OnlineSellerItem, ReclaimRequest } from "@/lib/online-client-market";

type Translate = (key: MessageKey, values?: MessageValues) => string;
export type PriceTarget = Pick<OnlineSellerItem, "id" | "cyclePriceMinor" | "paidThrough" | "followingMonthAt" | "priceChange">;

export function priceDate(at: number, locale: string) {
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(at * 1000);
}

export function editPrice(item: PriceTarget | undefined, price: number, apply: boolean, now: number, locale: string, t: Translate) {
  if (!item?.paidThrough || !item.followingMonthAt || item.paidThrough <= now) return null;
  const { priceChange: old, cyclePriceMinor: current } = item;
  const raise = price > current;
  const effectiveAt = raise && item.paidThrough - now < 7 * 86400 ? item.followingMonthAt : item.paidThrough;
  const fixed = old?.agreedAt != null && price > old.priceMinor;
  const valid = price > 0 && price !== current && price !== old?.priceMinor && !fixed;
  const values = { price: formatUsdMoney(price, locale), date: priceDate(effectiveAt, locale) };
  return {
    keep: t("clientMarket.price.keep", { price: formatUsdMoney(old?.priceMinor ?? current, locale) }),
    hint: fixed ? t("clientMarket.price.fixed") : valid ? t(raise ? "clientMarket.price.raise" : "clientMarket.price.lower", values) : "",
    proposal: apply && valid ? { leaseId: item.id, effectiveAt, expectedVersion: old?.version ?? null } : undefined,
    valid,
  };
}

export function priceLine(role: "seller" | "buyer", current: number, change: ClientPriceChange | null | undefined, locale: string, t: Translate) {
  if (!change) return "";
  const lower = change.priceMinor < current;
  const agreed = change.agreedAt != null;
  const values = { price: formatUsdMoney(change.priceMinor, locale), date: priceDate(change.effectiveAt, locale), current: formatUsdMoney(current, locale) };
  if (role === "seller") return t("clientMarket.price.seller", { ...values,
    status: t(lower ? "clientMarket.price.automatic" : agreed ? "clientMarket.price.agreed" : "clientMarket.price.waiting") });
  if (lower) return t("clientMarket.price.discount", values);
  return t("clientMarket.price.buyer", values) + (agreed ? " · " + t("clientMarket.price.agreed") : "");
}

export function reclaimChoices(end: number | null | undefined, now: number): ReclaimRequest["mode"][] {
  return end && end - now > 72 * 3600 ? ["period_end", "notice", "immediate"] : ["notice", "immediate"];
}

/** When a rental would end without the seller, in seconds. Null for an open-ended free one. */
export function rentalOwnEnd(item: Pick<OnlineSellerItem, "paidThrough" | "termEndsAt" | "trialSecondsRemaining">, now: number) {
  return item.paidThrough ?? item.termEndsAt ?? (item.trialSecondsRemaining ? now + item.trialSecondsRemaining : null);
}

/** Whether the Router will count this reclaim: only one set for before the rental's own end. */
export function reclaimCounts(mode: ReclaimRequest["mode"], ownEnd: number | null | undefined, now: number) {
  if (mode === "period_end") return false;
  return ownEnd == null || (mode === "immediate" ? now : now + 86400) < ownEnd;
}

export function walletGap(available: string, committed: string, price: number) {
  const gap = BigInt(price) * 86400n + BigInt(committed) - BigInt(available);
  return gap > 0n ? gap : 0n;
}
