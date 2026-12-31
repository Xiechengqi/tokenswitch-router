"use client";

import * as React from "react";
import Link from "next/link";
import { ArrowUpRight } from "lucide-react";
import { ExpandableRecordTable, RecordDetailList } from "@/components/common/expandable-record-table";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useClock, useDaily, useNow, useWords } from "@/components/market/daily/common";
import { sellingOutage } from "@/components/market/daily/messages";
import { currentQuota, listedOffers, money, nextQuota, offerStatus, paidBuyers, planName, quotaSize, type Offer } from "@/components/market/daily/model";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { AccountInlineLoading, AccountSectionError } from "./account-section";

export function useDailyListings(enabled: boolean) {
  const [version, retry] = React.useReducer(n => n + 1, 0);
  const { data, error, loading } = useDaily<{ items: Offer[] }>(enabled ? "me/offers" : null, version, 60_000);
  const valid = Array.isArray(data?.items);
  const rows = valid ? listedOffers(data.items) : [];
  return { rows, count: valid ? rows.length : undefined, error: error || (enabled && !loading && !valid), retry };
}

function Sold({ offer }: { offer: Offer }) {
  const { t } = useLocaleText();
  const w = useWords();
  return <div className="wrap-anywhere tabular-nums">
    {quotaSize(offer.whole, offer.soldDailyUsd, w)}
    {!offer.whole && <p className="text-xs text-slate-500">{t("account.market.col.total")} {quotaSize(false, offer.totalDailyUsd, w)}</p>}
  </div>;
}

export function AccountDailyListings({ offers }: { offers: Offer[] }) {
  const { t } = useLocaleText();
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  return (
    <ExpandableRecordTable
      compact
      ariaLabel={t("account.listings.shareSection")}
      rows={offers}
      rowKey={offer => offer.id}
      rowLabel={offer => offer.shareName || planName(offer, w)}
      rowTone={offer => offer.outage ? "attention" : undefined}
      columns={[
        { id: "share", header: t("account.market.col.share"), className: "wrap-anywhere", cell: offer => (
          <><strong className="font-medium">{planName(offer, w)}</strong><p className="text-xs text-slate-600">{offer.shareName}</p></>
        ) },
        { id: "status", header: t("account.market.col.status"), className: "w-[38%] wrap-anywhere lg:w-1/4", cell: offer => {
          const outage = sellingOutage(offer, now, w, clock.at);
          return <>
            {offerStatus(offer, w).label}
            {outage && <p className="mt-1 text-xs leading-5 text-amber-800">{outage.title}<br />{outage.fix}</p>}
          </>;
        } },
        { id: "sold", header: t("account.market.col.sold"), minWidth: "lg", cell: offer => <Sold offer={offer} /> },
        { id: "buyers", header: t("account.market.col.buyers"), className: "w-16 text-right tabular-nums lg:w-20", cell: offer => offer.buyers },
        { id: "credited", header: t("account.market.col.credited"), minWidth: "lg", className: "wrap-anywhere text-right tabular-nums", cell: offer => money(offer.creditedUnits) },
        { id: "pending", header: t("account.market.col.pending"), minWidth: "lg", className: "wrap-anywhere text-right tabular-nums", cell: offer => money(offer.escrowUnits) },
      ]}
      renderDetail={offer => <OfferBuyers offer={offer} />}
    />
  );
}

function OfferBuyers({ offer }: { offer: Offer }) {
  const { t } = useLocaleText();
  const w = useWords();
  const clock = useClock();
  const [version, retry] = React.useReducer(n => n + 1, 0);
  const { data, error, loading } = useDaily<Offer>(`me/offers/${encodeURIComponent(offer.id)}`, version + offer.revision + offer.soldDailyUsd, 60_000);
  const buyers = Array.isArray(data?.subscriptions) ? paidBuyers(data.subscriptions)
    : data?.buyers === 0 && data.subscriptions == null ? [] : undefined;
  return (
    <div className="grid min-w-0 gap-3">
      <div className="lg:hidden">
        <RecordDetailList items={[
          { label: t("account.market.col.sold"), value: <Sold offer={offer} /> },
          { label: t("account.market.col.credited"), value: money(offer.creditedUnits) },
          { label: t("account.market.col.pending"), value: money(offer.escrowUnits) },
        ]} />
      </div>
      {error || (!buyers && !loading) ? <AccountSectionError message={error || t("account.market.buyersUnavailable")} onRetry={retry} />
        : !buyers ? <AccountInlineLoading />
        : !buyers.length ? <p className="text-sm text-slate-500">{t("account.market.noBuyers")}</p> : (
          <ul aria-label={t("account.market.col.buyers")} className="divide-y divide-slate-200">
            {buyers.map(buyer => {
              const next = nextQuota(buyer, offer.whole, w);
              return (
                <li key={buyer.id} className="grid min-w-0 gap-2 py-2 lg:grid-cols-[1fr_2fr]">
                  <span className="wrap-anywhere font-medium">{buyer.buyerEmail || "—"}</span>
                  <RecordDetailList items={[
                    { label: t("account.market.col.current"), value: currentQuota(buyer, offer.whole, w, clock.day) },
                    { label: t("account.market.col.next"), value: <>{next.text}{next.pending && <p className="text-xs text-slate-600">{t("shareMarket.load.pending")}</p>}</> },
                    { label: t("account.market.detail.expires"), value: buyer.periodEndMs ? clock.day(buyer.periodEndMs) : "—" },
                  ]} />
                </li>
              );
            })}
          </ul>
        )}
      <Link href={shareMarketHref({ workspace: "selling", shareId: offer.shareId })}
        className="inline-flex h-9 items-center gap-1 justify-self-end rounded text-sm font-medium text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        {t("account.share.manageInMarket")}<ArrowUpRight aria-hidden className="size-3.5" />
      </Link>
    </div>
  );
}
