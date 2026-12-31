"use client";
import { Alert } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Facts, label, sub } from "@/components/market/daily/common";
import type { SellerRentalRecord } from "@/lib/online-client-market";
import { cn } from "@/lib/utils";
import { reclaimText, recordRows } from "./seller-record";

export function ClientSellerRecord({ record }: { record?: SellerRentalRecord }) {
  const { locale, t } = useLocaleText();
  if (!record) return null;
  return (
    <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-3 wrap-anywhere">
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
        <h4 className={label}>{t("clientMarket.record.title")}</h4>
        {record.rentals ? <span className={sub}>{t("clientMarket.record.scope")}</span> : null}
      </div>
      {record.rentals ? <Facts rows={recordRows(record, locale, t)} /> : <p className="text-sm text-slate-900">{reclaimText(record, t)}</p>}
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
