"use client";

import { ArrowUpRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { providerRankingHref } from "@/lib/dashboard-nav";
import { cn } from "@/lib/utils";
import { Facts, label, sub, useWords } from "./common";
import { duration, forcedRefundCount, forcedRefundText, rankComparison, type SellerProfile, type SellerRecord } from "./model";

export function SellerName({ profile }: { profile: SellerProfile }) {
  const { t } = useLocaleText();
  const name = profile.official ? t("providers.officialName") : profile.displayName;
  return (
    <a
      href={providerRankingHref(profile.id)}
      target="_blank"
      rel="noopener"
      title={name}
      className="inline-flex min-w-0 max-w-full items-center gap-0.5 rounded-sm font-medium text-primary hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
    >
      <span className="truncate">{name}</span>
      <ArrowUpRight aria-hidden className="size-3.5 shrink-0" />
      <span className="sr-only">{t("shareMarket.record.newTab")}</span>
    </a>
  );
}

export function SellerHistory({ record, profile, compact, className }: { record?: SellerRecord; profile?: SellerProfile; compact?: boolean; className?: string }) {
  const { t } = useLocaleText();
  const w = useWords();
  if (!record) return null;
  const { sellingDays, deliveredDays, renewals, claims } = record;
  const age = sellingDays === null ? t("shareMarket.record.new") : t("shareMarket.record.age", { days: sellingDays });
  const terms = !renewals ? null : renewals.completed
    ? t("shareMarket.record.terms", { completed: renewals.completed, renewed: renewals.renewed })
    : t(renewals.sellerStopped ? "shareMarket.record.noEligible" : "shareMarket.record.noTerms");
  if (compact) {
    const refunds = forcedRefundText(forcedRefundCount(claims), t);
    const line = refunds ?? (sellingDays !== null && terms ? `${age} · ${terms}` : age);
    return <span title={line} className={cn(sub, "block min-w-0 truncate tabular-nums", refunds && "font-medium text-amber-800", className)}>{line}</span>;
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
  const { single, total } = rankComparison(profile?.rankedCount);
  return (
    <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-3 wrap-anywhere">
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
        <h4 className={label}>{t("shareMarket.record.title")}</h4>
        <span className={sub}>{t("shareMarket.record.scope")}</span>
      </div>
      {profile && (
        <p className={cn(sub, "flex min-w-0 flex-wrap items-center gap-x-1")}>
          {t("shareMarket.catalog.seller")}
          <SellerName profile={profile} />
          {profile.rankPosition != null && !single && (
            <span>· {total == null
              ? t("shareMarket.record.rank", { rank: profile.rankPosition })
              : t("shareMarket.record.rankOf", { rank: profile.rankPosition, count: total })}</span>
          )}
        </p>
      )}
      <Facts rows={rows} />
    </section>
  );
}

export function SellerPreview({ record, profile }: { record: SellerRecord; profile?: SellerProfile }) {
  const { t } = useLocaleText();
  return (
    <details className="min-w-0">
      <summary className={cn(label, "h-9 cursor-pointer rounded-lg py-2 leading-5 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring")}>
        {t("shareMarket.record.preview")}
      </summary>
      <SellerHistory record={record} profile={profile} />
      <p className={cn(sub, "mt-2")}>{t("shareMarket.record.method")}</p>
      <p className={sub}>{t("shareMarket.record.privacy")}</p>
    </details>
  );
}
