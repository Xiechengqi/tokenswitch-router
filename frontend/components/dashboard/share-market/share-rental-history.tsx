"use client";

import { Button } from "@heroui/react";
import { ExpandableRecordTable, type RecordTableColumn } from "@/components/common/expandable-record-table";
import { RentalHistorySection } from "@/components/common/rental-history-section";
import { ViolationBadge } from "../violation-badge";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ShareMarketSubscription } from "@/lib/types";
import { cn } from "@/lib/utils";
import { RentalApps, rentalPrice, useShareMarketRentalActions } from "./rental-controls";
import { formatShortDate, ShareRentalDetail } from "./share-rental-detail";
import { needsRentalAttention, rentalShareLabel } from "./subscription-utils";
import { subscriptionStatusKey } from "./market-utils";
import type { useShareRentals } from "./use-share-rentals";

export function ShareRentalHistory({ model, onChanged }: {
  model: ReturnType<typeof useShareRentals>;
  onChanged: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  const rentals = useShareMarketRentalActions(onChanged);
  const columns: RecordTableColumn<ShareMarketSubscription>[] = [
    {
      id: "share",
      header: t("account.market.col.share"),
      cell: (subscription) => (
        <div className="grid min-w-0 gap-0.5">
          <span className="flex min-w-0 items-center gap-2">
            <span className="hidden sm:inline-flex"><RentalApps subscription={subscription} size={14} /></span>
            <span className="min-w-0 truncate font-medium" title={rentalShareLabel(subscription)}>{rentalShareLabel(subscription)}</span>
          </span>
          <span className="flex min-w-0 items-center gap-1.5 md:hidden">
            <span className="truncate text-xs text-muted-foreground">{subscription.ownerEmail}</span>
            <ViolationBadge count={subscription.violations30d} />
          </span>
        </div>
      ),
    },
    {
      id: "provider",
      header: t("account.market.col.provider"),
      minWidth: "md",
      cell: (subscription) => (
        <span className="flex min-w-0 items-center gap-1.5">
          <span className="truncate text-muted-foreground" title={subscription.ownerEmail}>{subscription.ownerEmail}</span>
          <ViolationBadge count={subscription.violations30d} />
        </span>
      ),
    },
    {
      id: "status",
      header: t("account.market.col.status"),
      className: "w-16 sm:w-32",
      cell: (subscription) => (
        <span className={cn("block truncate", needsRentalAttention(subscription) || subscription.openWalletDispute ? "font-medium text-amber-700" : null)}>
          {t(subscriptionStatusKey(subscription.status) ?? "shareMarket.unavailable")}
        </span>
      ),
    },
    {
      id: "price",
      header: t("account.market.col.price"),
      className: "w-20 sm:w-28",
      cell: (subscription) => <span className="block truncate tabular-nums">{rentalPrice(subscription, locale, t)}</span>,
    },
    {
      id: "ended",
      header: t("rentalAudit.ended"),
      minWidth: "lg",
      className: "w-36",
      cell: item => formatShortDate(item.releasedAt, locale),
    },
  ];
  return <RentalHistorySection id="share-rental-history" title={t("account.share.history")} count={model.total}>
    {rentals.error && <p role="alert">{rentals.error}</p>}
    {model.failed && <div role="alert" className="flex items-center gap-2 text-sm text-danger">
      {t("clientShares.loadError")} <Button size="sm" variant="outline" onPress={model.retry}>{t("common.retry")}</Button>
    </div>}
    {!model.ready && !model.failed && <p className="py-4 text-sm text-muted-foreground">{t("common.loading")}</p>}
    {model.ready && <ExpandableRecordTable rows={model.history} rowKey={item => item.id} rowLabel={rentalShareLabel}
      columns={columns} ariaLabel={t("account.share.history")}
      rowTone={item => needsRentalAttention(item) || item.openWalletDispute ? "attention" : undefined}
      renderDetail={(subscription) => <ShareRentalDetail subscription={subscription} busy={rentals.busyId === subscription.id}
        {...rentals.rowActions(subscription)} onChanged={onChanged} />}
      empty={<p className="text-sm text-muted-foreground">{t("account.share.historyEmpty")}</p>} />}
    {model.more && <Button variant="ghost" className="h-9 justify-self-start" isDisabled={model.loadingMore}
      onPress={model.loadMore}>{t(model.loadingMore ? "common.loading" : "marketWallet.more")}</Button>}
    {rentals.dialog}
  </RentalHistorySection>;
}
