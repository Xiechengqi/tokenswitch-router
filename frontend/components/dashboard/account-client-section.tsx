"use client";

import * as React from "react";
import Link from "next/link";
import { Button, toast } from "@heroui/react";
import { ChevronDown } from "lucide-react";
import { ExpandableRecordTable, RecordDetailList } from "@/components/common/expandable-record-table";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientTerminationDialog } from "@/components/market/client-termination-dialog";
import { ClientTerminationRecord } from "@/components/market/client-terminations-panel";
import type { ClientTerminationAction } from "@/lib/client-termination";
import { clientHistoryFocus } from "@/lib/account-market-records";
import { getClientSellerHistory, getCurrentClientSellerItems } from "@/lib/client-seller-summary";
import { MarketPagination } from "./share-market/market-pagination";
import { useAccountListingRead } from "./use-account-listing-read";
import { clientMarketMineHref } from "@/lib/dashboard-nav";
import { formatUsdMoney } from "@/lib/market-money";
import { trialDuration } from "@/lib/client-checkout";
import { cancelOnlineReclaim, clientDisplayName, clientLeaseTerm, clientLeaseTermText, onlineMarketError, type OnlineSellerItem as SellerItem } from "@/lib/online-client-market";
import { ClientReclaimDialog, type ClientReclaimTarget } from "./client-market/client-reclaim-dialog";
import { AccountInlineLoading, AccountSectionError } from "./account-section";
import { endReasonKey, sellerStatusKey } from "./client-market/host-utils";
import { rentalOwnEnd } from "./client-market/price-changes";
import { useBilledTime } from "./client-market/online-shop";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import { useAccountClientTerminations } from "./use-account-client-terminations";

const currentRentals = (signal: AbortSignal) => getCurrentClientSellerItems({ signal });

export function useClientListings(actor: string | undefined, focus: string | null) {
  const current = useAccountListingRead(actor ? currentRentals : null);
  const [page, setPage] = React.useState(1);
  const loadHistory = React.useCallback((signal: AbortSignal) => getClientSellerHistory(page, "", signal), [page]);
  const history = useAccountListingRead(actor ? loadHistory : null);
  const terminations = useAccountClientTerminations(actor, "provider", focus);
  const [open, setOpen] = React.useState(false);
  const focused = React.useRef<string | null>(null);
  const { currentKey, historyKey, open: found } = clientHistoryFocus(current.data ?? [], history.data?.items ?? [], focus);

  // Old links can point past page one. Stop looking once resolved so a poll
  // cannot reopen history or move a reader back from another page.
  React.useEffect(() => {
    const result = history.data;
    if (!focus || focused.current === focus || !current.data || !result) return;
    if (!currentKey && !found && result.page * result.pageSize < result.total) {
      setPage(result.page + 1);
      return;
    }
    focused.current = focus;
    if (found) setOpen(true);
    else setPage(1);
  }, [focus, current.data, currentKey, history.data, found]);

  const retry = () => { current.retry(); history.retry(); };
  return { count: current.data?.length, error: current.error, retry, current, currentKey, history, historyKey, open, setOpen, setPage, terminations };
}

export function AccountClientSection({ listings }: { listings: ReturnType<typeof useClientListings> }) {
  const { t, locale } = useLocaleText();
  const { current, currentKey, history, historyKey, open, setOpen, setPage, terminations, retry } = listings;
  const page = history.data;
  const [selection, setSelection] = React.useState<{ id: string; action?: ClientTerminationAction } | null>(null);
  const [reclaiming, setReclaiming] = React.useState<ClientReclaimTarget | null>(null);
  const [cancelling, setCancelling] = React.useState(false);
  const billedTime = useBilledTime();
  const date = (sec: number | null | undefined) => sec ? new Date(sec * 1000).toLocaleString(locale) : "—";
  const status = (entry: SellerItem) => entry.reclaimEffectiveAt != null && ["starting", "active"].includes(entry.state)
    ? t(entry.reclaimMode === "idle" ? "clientMarket.idle.scheduled" : "clientMarket.reclaim.scheduledShort", { date: date(entry.reclaimEffectiveAt) })
    : t(sellerStatusKey(entry.state, { paused: entry.paused && entry.state !== "released" }));
  async function cancelReclaim(entry: SellerItem) {
    if (cancelling) return;
    setCancelling(true);
    try {
      const result = await cancelOnlineReclaim(entry.id);
      toast.success(t(result?.renewalRestored ? "clientMarket.reclaim.cancelledRenewal" : "clientMarket.reclaim.cancelled"));
      retry();
    } catch (cause) {
      toast.danger(onlineMarketError(cause, t));
    } finally {
      setCancelling(false);
    }
  }
  const byId = new Map(terminations.items.map((item) => [item.id, item]));
  const table = (items: SellerItem[], focusKey: string | null, label: string) => (
    <ExpandableRecordTable
      compact
      rows={items}
      rowKey={entry => entry.id}
      rowLabel={clientDisplayName}
      rowTone={entry => entry.state === "share_in_use" ? "attention" : undefined}
      ariaLabel={label}
      focusKey={focusKey}
      columns={[
        { id: "client", className: "wrap-anywhere", header: t("online.clientColumn"), cell: entry => clientDisplayName(entry) },
        { id: "status", header: t("account.market.col.status"), cell: status },
        { id: "renter", className: "wrap-anywhere", header: t("account.market.col.renter"), cell: entry => entry.tenantEmail || t("account.market.notRented"), minWidth: "md" },
      ]}
      renderDetail={(entry) => {
        const termination = entry.terminationId ? byId.get(entry.terminationId) : null;
        return (
          <div className="grid gap-3">
            <RecordDetailList
              items={[
                {
                  label: t("account.client.offer"),
                  value: entry.cyclePriceMinor
                    ? t("rentalAudit.monthlyPrice", { price: formatUsdMoney(entry.cyclePriceMinor, locale) })
                    : t("shareMarket.free"),
                },
                {
                  label: t("account.market.col.renter"),
                  value: entry.tenantEmail || t("account.market.notRented"),
                },
                {
                  label: t("account.market.col.term"),
                  value: clientLeaseTermText(clientLeaseTerm(entry), t, date, (seconds) => trialDuration(seconds, locale)) || "—",
                },
                ...(billedTime(entry) ? [{ label: t("clientRentals.billedHours"), value: billedTime(entry) }] : []),
                ...(entry.incomeUnits != null ? [{ label: t("clientMarket.seller.income"), value: formatWalletUnits(entry.incomeUnits, "$", locale) }] : []),
                ...(entry.endReason ? [{ label: t("clientRentals.reason"), value: t(endReasonKey(entry.endReason)) }] : []),
              ]}
            />
            {entry.reclaimEffectiveAt != null || entry.reclaimable ? (
              <div className="flex flex-wrap gap-2">
                {entry.reclaimMode !== "idle" && entry.reclaimEffectiveAt != null && entry.reclaimEffectiveAt * 1000 > Date.now() ? (
                  <Button size="sm" className="h-9" variant="outline" isDisabled={cancelling} onPress={() => void cancelReclaim(entry)}>
                    {t("clientMarket.reclaim.cancel")}
                  </Button>
                ) : null}
                {entry.reclaimable && entry.reclaimMode !== "immediate" ? (
                  <Button size="sm" className="h-9" variant="outline" onPress={() => setReclaiming({ leaseId: entry.id, name: clientDisplayName(entry), escalate: entry.reclaimMode !== "idle" && entry.reclaimEffectiveAt != null, canReclaimUnused: entry.idle?.canReclaimUnused, starting: entry.state === "starting",
                    ownEnd: rentalOwnEnd(entry, Math.floor(Date.now() / 1000)), reclaimed: page?.rentalRecord?.reclaimed, compensation: entry.reclaimCompensation })}>
                    {t(entry.reclaimMode !== "idle" && entry.reclaimEffectiveAt != null ? "clientMarket.reclaim.escalate" : "clientMarket.reclaim.action")}
                  </Button>
                ) : null}
              </div>
            ) : null}
            {entry.terminationId && !termination && (
              <Button size="sm" className="h-9" variant="outline" onPress={() => setSelection({ id: entry.terminationId! })}>
                {t("online.exitRecord")}
              </Button>
            )}
            {termination && (
              <ClientTerminationRecord
                item={termination}
                role="provider"
                onOpen={(item, action) => setSelection({ id: item.id, action })}
              />
            )}
            {entry.listingId && (
              <Link
                className="inline-flex h-9 items-center justify-self-start rounded text-sm text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                href={clientMarketMineHref(entry.listingId)}
              >
                {t("account.client.manageInMarket")}
              </Link>
            )}
          </div>
        );
      }}
    />
  );
  return <>
    {current.data?.length ? table(current.data, currentKey, t("account.listings.clientSection")) : null}
    {history.error && <AccountSectionError message={t("clientMarket.shop.historyUnavailable")} onRetry={history.retry} />}
    {!page ? !history.error && <AccountInlineLoading /> : page.total > 0 ? (
        <section aria-labelledby="client-history" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
          <h4 id="client-history">
            <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}
              className="inline-flex h-9 items-center rounded text-xs font-semibold uppercase tracking-wide text-slate-500 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
              {t("account.listings.history")}<span className="ml-1.5 tabular-nums text-slate-400">{page.total}</span>
              <ChevronDown aria-hidden className={open ? "ml-2 size-4 rotate-180" : "ml-2 size-4"} />
            </button>
          </h4>
          {open && <>
            {table(page.items, historyKey, t("account.listings.history"))}
            <MarketPagination page={page.page} pageCount={Math.ceil(page.total / page.pageSize)} onPageChange={setPage} />
          </>}
        </section>
      ) : null}
    {terminations.error && <AccountSectionError message={t("account.market.terminationsUnavailable")} onRetry={() => void terminations.reload()} />}
    {terminations.nextCursor && (open || !!current.data?.some(row => row.terminationId)) && <Button size="sm" className="h-9" variant="ghost" onPress={() => void terminations.more()}>{t("account.market.earlierTerminations")}</Button>}
    <ClientReclaimDialog target={reclaiming} onClose={() => setReclaiming(null)} onDone={() => { toast.success(t("clientMarket.reclaim.done")); retry(); }} />
    <ClientTerminationDialog terminationId={selection?.id || null} initialRole="provider" initialAction={selection?.action}
      onClose={() => setSelection(null)} onChanged={() => { void terminations.reload(); retry(); }} />
  </>;
}
