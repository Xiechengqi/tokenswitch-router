import type { MessageKey, MessageValues } from "@/lib/i18n";
import type { ReclaimRequest, SellerRentalRecord } from "@/lib/online-client-market";
import { reclaimCounts } from "./price-changes";

type Translate = (key: MessageKey, values?: MessageValues) => string;

/** One line for the offer card. A new seller is not "0 times". */
export function reclaimText(record: SellerRentalRecord, t: Translate) {
  if (!record.rentals) return t(record.everRented ? "clientMarket.record.idle" : "clientMarket.record.never");
  return t("clientMarket.record.count", { reclaimed: record.reclaimed, rentals: record.rentals });
}

/** What a reclaim will do to the seller's own record. An order that never opened has none. */
export function reclaimEffectText(
  target: { starting?: boolean; ownEnd?: number | null; reclaimed?: number },
  mode: ReclaimRequest["mode"],
  now: number,
  t: Translate,
) {
  if (target.starting) return "";
  if (!reclaimCounts(mode, target.ownEnd, now)) return t("clientMarket.record.countsNot");
  return target.reclaimed == null
    ? t("clientMarket.record.countsUnknown")
    : t("clientMarket.record.counts", { count: target.reclaimed + 1 });
}

export function recordRows(record: SellerRentalRecord, locale: string, t: Translate): [string, string][] {
  const unit = (count: number, name: "day" | "hour") =>
    new Intl.NumberFormat(locale, { style: "unit", unit: name, unitDisplay: "long" }).format(count);
  const days = (count: number) => (count < 1 ? t("clientMarket.record.underDay") : unit(count, "day"));
  const { reclaimed, violationClaimed, longestDays, medianDays, medianReclaimHours: used } = record;
  const rows: [string, string][] = [
    [t("clientMarket.record.rentals"), t("clientMarket.record.times", { count: record.rentals })],
    [t("clientMarket.record.active"), t("clientMarket.record.units", { count: record.active })],
    [t("clientMarket.record.reclaimed"), violationClaimed
      ? t("clientMarket.record.violations", { count: reclaimed, violations: violationClaimed })
      : t("clientMarket.record.times", { count: reclaimed })],
  ];
  if (medianDays != null) rows.push([t("clientMarket.record.length"), days(medianDays)]);
  if (longestDays != null) rows.push([t("clientMarket.record.longest"), days(longestDays)]);
  if (used != null) {
    rows.push([t("clientMarket.record.used"),
      used < 1 ? t("clientMarket.record.underHour") : used < 48 ? unit(used, "hour") : unit(Math.floor(used / 24), "day")]);
  }
  return rows;
}
