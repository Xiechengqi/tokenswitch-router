"use client";
import { Alert } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Facts, label, sub } from "@/components/market/daily/common";
import type { SellerRentalRecord } from "@/lib/online-client-market";
import { cn } from "@/lib/utils";
import { reclaimText, recordRows } from "./seller-record";

export function ClientSellerRecord({ record, inline = false }: { record?: SellerRentalRecord; inline?: boolean }) {
  const { locale, t } = useLocaleText();
  if (!record) return null;
  const empty = record.rentals ? null : <p className="text-sm text-slate-900">{reclaimText(record, t)}</p>;
  if (inline && empty) return empty;
  const highlight = inline && record.frequentReclaims ? t("clientMarket.record.reclaimed") : null;
  return (
    <section className={cn("grid min-w-0 gap-2 wrap-anywhere", !inline && "rounded-lg border border-slate-300 bg-slate-50 px-3 py-3")}>
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
        <h4 className={label}>{t("clientMarket.record.title")}</h4>
        {record.rentals ? <span className={sub}>{t("clientMarket.record.scope")}</span> : null}
      </div>
      {empty ?? <Facts rows={recordRows(record, locale, t).map(([name, value]) => [
        name, name === highlight ? <span className="text-amber-800">{value}</span> : value,
      ])} />}
      <p className={sub}>{t("clientMarket.record.note")}</p>
    </section>
  );
}

/** The seller's own copy of what buyers see. */
export function ClientSellerPreview({ record }: { record?: SellerRentalRecord }) {
  const { t } = useLocaleText();
  if (!record?.everRented) return null;
  return (
    <details className="min-w-0">
      <summary className={cn(label, "h-9 cursor-pointer rounded-lg py-2 leading-5 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring")}>
        {t("clientMarket.record.preview")}
      </summary>
      <ClientSellerRecord record={record} />
    </details>
  );
}

/** Before renting: the seller may take the Client back, and how often they did. */
export function ReclaimNotice({ record }: { record?: SellerRentalRecord }) {
  const { t } = useLocaleText();
  const rule = t("clientMarket.record.rule");
  if (!record?.reclaimed) return <p className="text-xs leading-5 text-slate-700">{rule}</p>;
  return (
    <Alert status="warning">
      <span>{rule} <strong className="font-semibold">{t("clientMarket.record.notice", { reclaimed: record.reclaimed, rentals: record.rentals })}</strong></span>
    </Alert>
  );
}

/** Before a paid rental: what each side pays for ending it early. Same rate for both. */
export function EarlyEndTerms({ rateBps }: { rateBps: number }) {
  const { t } = useLocaleText();
  const rate = rateBps / 100;
  return (
    <dl className="grid gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-2.5 text-xs leading-5">
      {([
        ["clientMarket.record.sellerEnds", "clientMarket.record.sellerPays"],
        ["clientMarket.record.youEnd", "clientMarket.record.youPay"],
      ] as const).map(([who, pays]) => (
        <div key={who} className="grid gap-x-3 sm:grid-cols-[7rem_minmax(0,1fr)]">
          <dt className="font-medium text-slate-900">{t(who)}</dt>
          <dd className="text-slate-700">{t(pays, { rate })}</dd>
        </div>
      ))}
    </dl>
  );
}
