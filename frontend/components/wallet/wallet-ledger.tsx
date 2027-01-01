"use client";

import * as React from "react";
import { ArrowUpRight, ChevronLeft, ChevronRight, Loader2, Undo2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { WalletBadge, type WalletBadgeTone } from "@/components/market/wallet-primitives";
import {
  ledgerAmount,
  ledgerCategory,
  ledgerEntryKey,
  ledgerFilters,
  ledgerHref,
  ledgerTime,
  shareRefundSubtitle,
  type LedgerFilter,
} from "@/lib/wallet-ledger";
import type { MarketTopupBuyerState, MarketWalletTopup, MarketWalletTransaction } from "@/lib/market-wallet-api";
import { formatCnyFen, formatMinorUsd, walletTopupCheckoutHref } from "@/lib/market-wallet-money";
import { topupResult } from "@/lib/topup-report";
import { chainReviewText } from "@/lib/dujiaopay-review";
import { perpayStatus } from "@/lib/perpay-review";
import { binanceStatus } from "@/lib/binance-pay-review";
import { topupReversalText } from "@/lib/topup-reversal";
import { isUncreatedTopup } from "@/lib/wallet-view";
import { cn } from "@/lib/utils";

export type { LedgerFilter } from "@/lib/wallet-ledger";
/** Rows per page. Every row is h-16, so the card never changes size. */
export const LEDGER_PAGE_SIZE = 8;
const ROW = "flex h-16 min-w-0 items-center gap-3";
/** LEDGER_PAGE_SIZE rows of h-16 (4rem). */
const LIST_HEIGHT = "h-[32rem]";
const PAGER_BUTTON = "inline-flex size-11 items-center justify-center rounded-xl border border-border text-foreground transition-all duration-200 hover:-translate-y-0.5 hover:border-accent/30 hover:shadow-sm active:scale-[0.98] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-40 motion-reduce:transition-none motion-reduce:hover:translate-y-0";

type SendBack = (email: string, amountUnits: string) => void;

function LedgerRow({ entry, order, onSendBack }: { entry: MarketWalletTransaction; order?: MarketWalletTopup; onSendBack?: SendBack }) {
  const { t, locale } = useLocaleText();
  const { requests, dailyUsd } = entry.detail ?? {};
  const amount = ledgerAmount(entry.deltaUnits, locale);
  const href = ledgerHref(entry);
  const email = entry.counterpartyEmail;
  const reversal = order && topupReversalText(order, t);
  const status = order && !reversal && binanceStatus(order);
  const refund = shareRefundSubtitle(entry, locale, t);
  const subtitle = refund ?? [
    reversal ?? (status && t(status)),
    entry.title,
    dailyUsd != null && t("walletPage.dailyUsd", { amount: dailyUsd }),
    requests != null && t(requests === 1 ? "walletPage.request" : "walletPage.requests", { count: requests }),
    email && t(amount.incoming ? "walletPage.paidFrom" : "walletPage.paidTo", { email }),
    ledgerTime(entry, locale),
  ].filter(Boolean).join(" · ");
  const content = (
    <>
      <div className={cn("grid min-w-0 flex-1 gap-0.5", refund && "max-sm:contents")}>
        <p className={cn("truncate text-sm font-medium", refund && "max-sm:flex-1")}>{t(ledgerEntryKey(entry.kind))}</p>
        <p className={cn("text-xs text-muted-foreground", refund
          ? "line-clamp-2 [overflow-wrap:anywhere] max-sm:order-last max-sm:basis-full"
          : "truncate")} title={subtitle}>{subtitle}</p>
      </div>
      {entry.kind === "transfer_in" && email ? (
        <button
          type="button"
          disabled={!onSendBack}
          onClick={() => onSendBack?.(email, entry.deltaUnits)}
          className={cn(
            "inline-flex h-9 shrink-0 items-center gap-1 rounded-lg px-2 text-xs font-semibold",
            "text-muted-foreground hover:bg-muted hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50",
            "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
          )}
        >
          <Undo2 className="size-3.5" aria-hidden />{t("walletPage.sendBack")}
        </button>
      ) : null}
      <span
        title={amount.exact}
        className={cn("shrink-0 text-sm font-semibold tabular-nums",
          amount.incoming ? "text-emerald-700" : "text-foreground")}
      >
        {amount.text}
      </span>
    </>
  );
  if (!href) return <li className={ROW}>{content}</li>;
  return (
    <li>
      <a
        href={href}
        className={cn(
          ROW, "rounded-lg transition-colors hover:bg-slate-50 hover:text-accent",
          refund && "max-sm:flex-wrap max-sm:content-center max-sm:gap-y-0.5",
          "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
        )}
      >
        {content}
      </a>
    </li>
  );
}

export { unitsToDollarInput } from "@/lib/wallet-view";

const STATE_TONE: Record<MarketTopupBuyerState, WalletBadgeTone> = {
  awaiting_payment: "accent",
  confirming: "warning",
  credited: "success",
  closed: "neutral",
};

function topupState(order: MarketWalletTopup): MarketTopupBuyerState {
  if (order.buyerView) return order.buyerView.state;
  if (order.status === "credited") return "credited";
  if (["expired", "cancelled"].includes(order.status)) return "closed";
  return order.status === "pending" && !order.buyerAbandonedAt ? "awaiting_payment" : "confirming";
}

/**
 * One activity list with plain filters instead of separate history cards.
 * Top-ups list orders (including unpaid ones); the other filters list balance
 * movements. A received transfer offers "send back" as an ordinary transfer.
 *
 * Pages are fixed-height and fixed-size. Server pages load on demand when a
 * page needs rows that have not been fetched yet.
 */
export function WalletLedger({
  topups,
  transactions,
  hasMoreTopups,
  hasMoreTransactions,
  loadMore,
  onSendBack,
}: {
  topups: MarketWalletTopup[];
  transactions: MarketWalletTransaction[];
  hasMoreTopups: boolean;
  hasMoreTransactions: boolean;
  loadMore: (kind: "topups" | "transactions") => Promise<void>;
  onSendBack?: SendBack;
}) {
  const { t, locale } = useLocaleText();
  const [filter, setFilter] = React.useState<LedgerFilter>("all");
  const [page, setPage] = React.useState(0);
  const [loading, setLoading] = React.useState(false);
  const [loadError, setLoadError] = React.useState(false);
  const inFlight = React.useRef(false);
  const date = (value: string) => {
    const parsed = new Date(value);
    return Number.isNaN(parsed.getTime()) ? value : new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(parsed);
  };
  const entries = filter === "all" ? transactions : transactions.filter((entry) => ledgerCategory(entry) === filter);
  const total = filter === "topup" ? topups.length : entries.length;
  const more = filter === "topup" ? hasMoreTopups : hasMoreTransactions;
  const first = page * LEDGER_PAGE_SIZE;
  const needed = first + LEDGER_PAGE_SIZE;
  const lastPage = Math.max(0, Math.ceil(total / LEDGER_PAGE_SIZE) - 1);
  const hasNext = total > needed || more;

  // Fetch older server pages until this page is full or history ends. Each
  // load re-renders with a new cursor, so this runs again with fresh counts.
  React.useEffect(() => {
    if (inFlight.current || loadError || !more || total >= needed) return;
    inFlight.current = true;
    setLoading(true);
    loadMore(filter === "topup" ? "topups" : "transactions")
      .catch(() => setLoadError(true))
      .finally(() => {
        inFlight.current = false;
        setLoading(false);
      });
  }, [filter, loadError, loadMore, loading, more, needed, total]);

  // A refresh can shorten history (for example after a filter change); never
  // stay on a page past the end.
  React.useEffect(() => {
    if (!more && page > lastPage) setPage(lastPage);
  }, [lastPage, more, page]);

  const choose = (next: LedgerFilter) => {
    setFilter(next);
    setPage(0);
    setLoadError(false);
  };
  const turn = (delta: number) => {
    setLoadError(false);
    setPage((current) => Math.max(0, current + delta));
  };
  const shown = Math.min(total, needed);
  // The total is known only once the whole history has been fetched.
  const range = total <= first ? "" : more
    ? t("walletPage.pageRange", { from: first + 1, to: shown })
    : t("walletPage.pageRangeTotal", { from: first + 1, to: shown, total });
  const waiting = total <= first && (loading || more) && !loadError;

  return (
    <section
      aria-labelledby="wallet-ledger-title"
      className="grid min-w-0 grid-cols-1 gap-4 rounded-2xl border border-border bg-card p-5 shadow-sm sm:p-6"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h2 id="wallet-ledger-title" className="shrink-0 text-xs font-semibold uppercase tracking-wide text-slate-500">
          {t("walletPage.ledger")}
        </h2>
        <div
          role="tablist"
          aria-label={t("walletPage.ledger")}
          className="flex min-w-0 flex-1 basis-full items-center gap-1 overflow-x-auto sm:basis-auto"
        >
          {ledgerFilters.map((item) => (
            <button
              key={item}
              type="button"
              role="tab"
              id={`wallet-ledger-tab-${item}`}
              aria-controls="wallet-ledger-panel"
              aria-selected={filter === item}
              onClick={() => choose(item)}
              className={cn(
                "inline-flex h-9 shrink-0 items-center whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors",
                "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                filter === item ? "bg-sky-100 font-semibold text-sky-800"
                  : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
              )}
            >
              {t(`walletPage.filter.${item}`)}
            </button>
          ))}
        </div>
      </div>
      <div
        id="wallet-ledger-panel"
        role="tabpanel"
        aria-labelledby={`wallet-ledger-tab-${filter}`}
        aria-busy={loading}
        className={cn(LIST_HEIGHT, "min-w-0 overflow-y-auto overscroll-contain")}
      >
        {waiting ? (
          <div className="flex h-full items-center justify-center text-muted-foreground">
            <Loader2 className="size-5 animate-spin motion-reduce:animate-none" aria-hidden />
            <span className="sr-only">{t("common.loading")}</span>
          </div>
        ) : loadError && total <= first ? (
          <div role="alert" className="flex h-full flex-col items-center justify-center gap-3 text-center text-sm text-muted-foreground">
            <p>{t("walletPage.pageFailed")}</p>
            <button type="button" onClick={() => setLoadError(false)} className={cn(PAGER_BUTTON, "w-auto px-4 font-medium")}>
              {t("common.retry")}
            </button>
          </div>
        ) : total <= first ? (
          <p className="flex h-full items-center justify-center text-center text-sm text-muted-foreground">{t("walletPage.empty")}</p>
        ) : (
          <ul className="divide-y divide-border">
            {filter === "topup"
              ? topups.slice(first, needed).map((order) => {
                const state = topupState(order);
                const reversal = topupReversalText(order, t);
                const status = reversal ? null : order.refundReference ? "walletPage.refunded" : binanceStatus(order);
                const review = reversal ? null : perpayStatus(order, t) ?? chainReviewText(order, t)
                  ?? (!status && topupResult(order) && state !== "credited"
                    ? t(order.status === "review_required" ? "marketWallet.status.review_required"
                      : order.status === "expired" ? "marketWallet.status.expired" : "marketWallet.status.cancelled") : null);
                const related = order.correctsOrderId ?? order.correctionOrderId;
                const closed = state === "closed" && (!!status || !!order.perpay);
                const fee = !closed && order.platformFeeMinor > 0 ? t("walletPage.feeIncluded", { fee: formatMinorUsd(order.platformFeeMinor), total: formatMinorUsd(order.amountMinor) }) : null;
                return (
                  <li key={order.id} className={ROW}>
                    <div className="grid min-w-0 flex-1 gap-0.5">
                      <p className="flex flex-wrap items-center gap-x-2 text-sm font-semibold tabular-nums">
                        {reversal ? (
                          <a className="inline-flex h-9 min-w-0 items-center gap-1 text-xs text-accent hover:underline focus-visible:outline-offset-[-2px]" href={walletTopupCheckoutHref(order.id)}>
                            {reversal}<ArrowUpRight className="size-4 shrink-0" aria-hidden />
                          </a>
                        ) : formatMinorUsd(closed ? order.amountMinor : order.creditAmountMinor ?? order.amountMinor)}
                        {!reversal && order.perpay && !order.perpay.review && !order.correctsOrderId ? <span className="ml-2 text-xs text-muted-foreground">{t("perpay.due", { amount: formatCnyFen(order.perpay.cnyAmountFen) })}</span> : null}
                      </p>
                      <div className="flex min-w-0 gap-2 text-xs text-muted-foreground">
                        <p className="truncate">{order.perpay?.receivedFen != null && !order.perpay.review ? t("perpay.received", { amount: formatCnyFen(order.perpay.receivedFen) }) + " · " : ""}{date(order.createdAt)}{fee ? ` · ${fee}` : ""}</p>
                        {related && <a className="shrink-0 text-xs text-accent hover:underline focus-visible:outline-offset-[-2px]" href={walletTopupCheckoutHref(related)}>
                          {t(order.correctsOrderId ? "walletPage.viewOriginal" : "walletPage.viewCorrection")}
                        </a>}
                      </div>
                    </div>
                    {state === "awaiting_payment" && order.buyerView?.canPay !== false ? (
                      <a href={walletTopupCheckoutHref(order.id)} target="_blank" rel="noopener noreferrer" className="inline-flex h-9 items-center gap-1 text-sm font-semibold text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
                        {t("walletPage.continuePay")}<ArrowUpRight className="size-4" aria-hidden />
                      </a>
                    ) : null}
                    {reversal && !order.perpay?.review ? null : review || status ? (
                      <a className="inline-flex min-h-9 max-w-[55%] items-center text-right text-xs font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]"
                        href={walletTopupCheckoutHref(order.id)}>
                        <span className="line-clamp-3 min-w-0 break-words">{review ?? (status && t(status))}</span><ArrowUpRight className="size-4 shrink-0" aria-hidden />
                      </a>
                    ) : <WalletBadge tone={order.perpay?.review ? "warning" : STATE_TONE[state]}>{order.perpay?.review ? t("perpay.review") : t(`walletPage.topupState.${isUncreatedTopup(order) ? "uncreated" : state}`)}</WalletBadge>}
                  </li>
                );
              })
              : entries.slice(first, needed).map((entry) => (
                <LedgerRow key={entry.id} entry={entry} onSendBack={onSendBack}
                  order={entry.kind === "topup" ? topups.find(o => o.id === entry.targetId) : undefined} />
              ))}
          </ul>
        )}
      </div>
      {page > 0 || hasNext ? (
        <nav aria-label={t("walletPage.pages")} className="flex min-w-0 items-center justify-between gap-3 border-t border-border pt-4">
          <p aria-live="polite" className="font-mono text-xs uppercase tracking-[0.15em] text-muted-foreground tabular-nums">{range}</p>
          <div className="flex gap-2">
            <button type="button" className={PAGER_BUTTON} aria-label={t("walletPage.prevPage")} disabled={page === 0} onClick={() => turn(-1)}>
              <ChevronLeft className="size-4" aria-hidden />
            </button>
            <button type="button" className={PAGER_BUTTON} aria-label={t("walletPage.nextPage")} disabled={!hasNext || waiting} onClick={() => turn(1)}>
              <ChevronRight className="size-4" aria-hidden />
            </button>
          </div>
        </nav>
      ) : null}
    </section>
  );
}
