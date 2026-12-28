"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";
import { Facts, label, sub, useWords } from "./common";
import { duration, type SellerRecord } from "./model";

export function SellerHistory({ record, compact, className }: { record?: SellerRecord; compact?: boolean; className?: string }) {
  const { t } = useLocaleText();
  const w = useWords();
  if (!record) return null;
  const { sellingDays, deliveredDays, renewals, claims } = record;
  const age = sellingDays === null ? t("shareMarket.record.new") : t("shareMarket.record.age", { days: sellingDays });
  const terms = !renewals ? null : renewals.completed
    ? t("shareMarket.record.terms", { completed: renewals.completed, renewed: renewals.renewed })
    : t(renewals.sellerStopped ? "shareMarket.record.noEligible" : "shareMarket.record.noTerms");
  if (compact) {
    const count = "total" in claims ? claims.adminRefunds + claims.timeouts : 0;
    const line = count
      ? t(count === 1 ? "shareMarket.record.oneRefund" : "shareMarket.record.refunds", { count })
      : sellingDays !== null && terms ? `${age} · ${terms}` : age;
    return <span title={line} className={cn(sub, "block min-w-0 truncate tabular-nums", count > 0 && "font-medium text-amber-800", className)}>{line}</span>;
  }
  const renewalText = !renewals ? t("shareMarket.record.hidden") : [
    terms,
    renewals.percent !== null && `${renewals.percent}%`,
    renewals.sellerStopped > 0 && t("shareMarket.record.stopped", { count: renewals.sellerStopped }),
  ].filter(Boolean).join(" · ");
  const claimText = "pending" in claims
    ? t(claims.pending ? "shareMarket.record.claimsOpen" : "shareMarket.record.claimsDone")
    : claims.total === 0 ? t("shareMarket.record.noClaims") : t("shareMarket.record.counts", {
      total: claims.total, seller: claims.sellerRefunds, admin: claims.adminRefunds, timeout: claims.timeouts, rejected: claims.rejected,
    });
  const rows: [string, string][] = [
    [age, t("shareMarket.record.delivery", { days: deliveredDays })],
    [t("shareMarket.record.renewals"), renewalText],
    [t("shareMarket.record.claims"), claimText],
  ];
  if ("total" in claims && claims.medianResponseMs !== null) {
    rows.push([t("shareMarket.record.median"), duration(claims.medianResponseMs, w)]);
  }
  return (
    <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-3 wrap-anywhere">
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
        <h4 className={label}>{t("shareMarket.record.title")}</h4>
        <span className={sub}>{t("shareMarket.record.scope")}</span>
      </div>
      <Facts rows={rows} />
    </section>
  );
}

export function SellerPreview({ record }: { record: SellerRecord }) {
  const { t } = useLocaleText();
  return (
    <details className="min-w-0">
      <summary className={cn(label, "h-9 cursor-pointer rounded-lg py-2 leading-5 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring")}>
        {t("shareMarket.record.preview")}
      </summary>
      <SellerHistory record={record} />
      <p className={cn(sub, "mt-2")}>{t("shareMarket.record.method")}</p>
      <p className={sub}>{t("shareMarket.record.privacy")}</p>
    </details>
  );
}
