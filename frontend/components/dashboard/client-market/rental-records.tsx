"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ChevronLeft, ChevronRight, Loader2 } from "lucide-react";
import { RentalHistorySection } from "@/components/common/rental-history-section";
import { ExpandableRecordTable, type RecordTableColumn } from "@/components/common/expandable-record-table";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { ApiError } from "@/lib/api";
import { clientRentalLabel, getClientRentals, type ClientRentalRecord, type ClientRentalPage, type ClientRentalSummary } from "@/lib/client-rentals";
import { parseAuditPageNumber } from "@/lib/client-rental-audit";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import { scrollToRentalHistory } from "@/lib/rental-navigation";
import { CLIENT_MARKET_POLL_MS } from "./host-utils";
import { lazyModule } from "@/components/common/lazy-module";
import { rentalRegions } from "./lazy-dialogs";

const [RentalDetail, preloadDetail] = lazyModule(
  async () => (await import("./rental-detail")).RentalDetail,
  { regions: rentalRegions },
);

export function ClientRentalHistory({ revision, onChanged, onTerminationOpen, onIndex }: {
  revision: number;
  onIndex: (rows: ClientRentalSummary[]) => void;
  onChanged: () => void;
  onTerminationOpen: (id: string) => void;
}) {
  const { locale, t } = useLocaleText();
  const [page, setPage] = React.useState<ClientRentalPage | null>(null);
  const [busy, setBusy] = React.useState(true);
  const [failed, setFailed] = React.useState(false);
  const [expanded, setExpanded] = React.useState(false);
  const [jump, setJump] = React.useState("1");
  const [invalidJump, setInvalidJump] = React.useState(false);
  const request = React.useRef<AbortController | null>(null);
  const canonicalPage = React.useRef(1);
  const jumpId = React.useId();
  const titleId = React.useId();
  const revokeAccess = React.useCallback(() => {
    request.current?.abort(); request.current = null;
    setPage(null); onIndex([]); setBusy(false); setFailed(true);
  }, [onIndex]);
  const load = React.useCallback(async (number: number, options?: { silent?: boolean; replace?: boolean }) => {
    if (options?.silent && request.current && !options.replace) return;
    request.current?.abort();
    const controller = new AbortController(); request.current = controller;
    if (!options?.silent) { setBusy(true); setFailed(false); }
    try {
      const next = await getClientRentals("history", number, undefined, controller.signal);
      if (controller.signal.aborted) return;
      canonicalPage.current = next.page;
      setPage(next); setJump(String(next.page)); setFailed(false);
      onIndex(next.currentIndex ?? []);
    } catch (cause) {
      if (controller.signal.aborted) return;
      setFailed(true);
      if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403)) {
        setPage(null); onIndex([]);
      }
    } finally {
      if (request.current === controller) { request.current = null; setBusy(false); }
    }
  }, [onIndex]);
  React.useEffect(() => {
    canonicalPage.current = 1;
    void load(1);
    return () => request.current?.abort();
  }, [load]);
  const previousRevision = React.useRef(revision);
  React.useEffect(() => {
    if (previousRevision.current === revision) return;
    previousRevision.current = revision;
    // Preserve expanded details while re-reading a page after a completed action.
    void load(canonicalPage.current, { silent: true, replace: true });
  }, [load, revision]);
  React.useEffect(() => {
    const poll = () => {
      if (!expanded && document.visibilityState === "visible") void load(canonicalPage.current, { silent: true });
    };
    const timer = window.setInterval(poll, CLIENT_MARKET_POLL_MS);
    document.addEventListener("visibilitychange", poll);
    return () => { window.clearInterval(timer); document.removeEventListener("visibilitychange", poll); };
  }, [expanded, load]);
  React.useEffect(() => {
    if (page) scrollToRentalHistory(titleId);
  }, [page, titleId]);
  const changePage = (number: number) => {
    if (busy || !page || number < 1 || number > page.totalPages) return;
    setInvalidJump(false); setPage(null); void load(number);
  };
  const money = (value: string) => formatWalletUnits(value, "$", locale);
  const date = (value: string | null) => value ? new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }).format(new Date(value)) : "—";
  const statusLabel = (row: ClientRentalRecord) =>
    t(row.status === "free" ? "shareMarket.free" : `rentalAudit.status.${row.status}`);
  const columns: RecordTableColumn<ClientRentalRecord>[] = [
    { id: "client", header: t("online.clientColumn"), cell: row => <div className="grid min-w-0 gap-0.5"><span className="truncate font-medium" title={clientRentalLabel(row)}>{clientRentalLabel(row)}</span>
      {row.idleDays ? <span className="text-xs leading-5 text-slate-600">{t("clientMarket.idle.ended", { days: row.idleDays })}</span> : null}
      <span className="flex min-w-0 items-center gap-1.5 md:hidden"><span className="truncate text-xs text-muted-foreground">{row.providerEmail || "—"}</span><ViolationBadge count={row.violations30d} /></span></div> },
    { id: "provider", header: t("account.market.col.provider"), minWidth: "md", cell: row => <span className="flex min-w-0 items-center gap-1.5"><span className="truncate text-muted-foreground" title={row.providerEmail || undefined}>{row.providerEmail || "—"}</span><ViolationBadge count={row.violations30d} /></span> },
    { id: "status", header: t("account.market.col.status"), className: "w-20 sm:w-40", cell: row => <div className="grid gap-0.5"><span className="truncate">{statusLabel(row)}</span>{row.attention !== "none" ? <span className="truncate text-xs text-amber-800" title={t(`rentalAudit.attention.${row.attention}`)}>{t(`rentalAudit.attention.${row.attention}`)}</span> : null}</div> },
      { id: "ended", header: t("rentalAudit.ended"), minWidth: "lg" as const, className: "w-40", cell: (row: ClientRentalRecord) => <span className="text-muted-foreground">{date(row.endedAt)}</span> },
      { id: "net", header: t("clientRentals.net"), className: "w-20 sm:w-24", cell: (row: ClientRentalRecord) => <span className="block truncate tabular-nums" title={row.money ? undefined : t("rentalAudit.moneyUnavailable")}>{row.money ? money(row.money.netUnits) : "—"}</span> },
  ];
  return <RentalHistorySection id={titleId} title={t("clientRentals.history")} count={page?.total} testId="client-rentals-history">
    {failed ? <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">{t("clientRentals.error")}<Button size="sm" variant="ghost" onPress={() => void load(canonicalPage.current)}>{t("common.retry")}</Button></div> : null}
    {busy ? <p role="status" className="flex items-center gap-2 py-6 text-sm text-muted-foreground"><Loader2 aria-hidden className="h-4 w-4 animate-spin" />{t("common.loading")}</p> : page ? <ExpandableRecordTable
      rows={page.items} rowKey={row => row.id} rowLabel={clientRentalLabel} columns={columns}
      ariaLabel={t("clientRentals.history")}
      rowTone={row => row.cleanupStatus === "failed" ? "danger" : row.attention !== "none" ? "attention" : undefined}
      onExpandedChange={setExpanded}
      preloadDetail={preloadDetail}
      renderDetail={row => <RentalDetail key={row.id} id={row.id} refreshKey={JSON.stringify([row.canOpen, row.status, row.attention, row.cleanupStatus, row.money, row.periodEnd, row.renewalPolicy])} onChanged={onChanged} onTerminationOpen={onTerminationOpen} onForbidden={revokeAccess} />}
      empty={<p className="text-sm text-muted-foreground">{t("clientRentals.historyEmpty")}</p>}
    /> : null}
    {page && page.total > 0 ? <nav className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground" aria-label={t("clientRentals.pagination")}>
      <span className="tabular-nums">{t("clientRentals.count", { count: page.total, page: page.page, pages: page.totalPages })}</span>
      <div className="flex flex-wrap items-center gap-1"><Button size="sm" variant="outline" isDisabled={busy || page.page <= 1} onPress={() => changePage(page.page - 1)}><ChevronLeft aria-hidden className="h-3.5 w-3.5" />{t("common.previous")}</Button><Button size="sm" variant="outline" isDisabled={busy || page.page >= page.totalPages} onPress={() => changePage(page.page + 1)}>{t("common.next")}<ChevronRight aria-hidden className="h-3.5 w-3.5" /></Button>
      <form className="flex items-center gap-1" onSubmit={event => { event.preventDefault(); const next = parseAuditPageNumber(jump, page.totalPages); setInvalidJump(next === null); if (next !== null) changePage(next); }}><label htmlFor={jumpId} className="sr-only">{t("rentalAudit.pageNumber")}</label><input id={jumpId} inputMode="numeric" maxLength={10} value={jump} disabled={busy} aria-invalid={invalidJump} aria-describedby={invalidJump ? `${jumpId}-error` : undefined} className="h-9 w-14 min-w-0 rounded-md border border-input bg-card px-2 text-foreground outline-none focus-visible:ring-inset focus-visible:ring-2 focus-visible:ring-ring" onChange={e => { setJump(e.target.value); setInvalidJump(false); }} /><Button size="sm" variant="outline" type="submit" isDisabled={busy}>{t("rentalAudit.jump")}</Button></form></div>
      {invalidJump ? <p id={`${jumpId}-error`} role="alert" className="w-full text-destructive">{t("rentalAudit.invalidPage", { pages: page.totalPages })}</p> : null}
    </nav> : null}
  </RentalHistorySection>;
}
