"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ArrowUpRight, ChevronDown, Download, KeyRound, Monitor, ReceiptText, Share2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { modelName } from "@/components/market/token/model-groups";
import type { MessageKey } from "@/lib/i18n";
import {
  downloadWalletStatement, getWalletStatement, type MarketWalletStatement, type StatementItem,
} from "@/lib/market-wallet-api";
import { formatWalletUnits, roundWalletUnits } from "@/lib/market-wallet-money";
import { ledgerEntryKey, ledgerHref } from "@/lib/wallet-ledger";
import { cn } from "@/lib/utils";

const VISIBLE = 5;
const focus = "focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
function money(units: string) {
  const n = BigInt(units);
  return n > -86_400n && n < 86_400n ? formatWalletUnits(units) : roundWalletUnits(units, 2);
}

function Amount({ units }: { units: string }) {
  const { locale } = useLocaleText();
  return (
    <span className="break-all tabular-nums" data-units={units} title={formatWalletUnits(units, "$", locale)}>{money(units)}</span>
  );
}

function BalanceCheck({ data: d, current, held }: { data: MarketWalletStatement; current: boolean; held: boolean }) {
  const { t } = useLocaleText();
  const refund = BigInt(d.spend.netUnits) < 0n;
  const changes: [MessageKey, string, boolean?][] = [
    ["walletPage.statement.topup", d.topupUnits],
    ["walletPage.entry.topup_reversal", d.topupReversalUnits, true],
    ["walletPage.entry.external_refund", d.externalRefundUnits, true],
    ["walletPage.statement.income", d.incomeUnits],
    ["walletPage.statement.transferIn", d.transferInUnits],
    ["walletPage.statement.transferOut", d.transferOutUnits, true],
    ["walletPage.statement.voucherRedeem", d.voucherRedeemUnits],
    ["walletPage.statement.voucherIssue", d.voucherIssueUnits, true],
    ["walletPage.statement.other", d.otherInUnits],
    ["walletPage.statement.other", d.otherOutUnits, true],
    refund ? ["walletPage.statement.netRefund", d.spend.netUnits.slice(1)] : ["walletPage.statement.spend", d.spend.netUnits, true],
  ];
  return (
    <div className="flex min-w-0 flex-wrap gap-x-1.5 border-t border-slate-300 pt-3 text-xs leading-5 text-slate-600">
      <span>{t("walletPage.statement.opening")} <Amount units={d.openingUnits} /></span>
      {changes.map(([label, units, out]) => units !== "0" && (
        <span key={`${label}-${out}`}>{out ? "−" : "+"} {t(label)} <Amount units={units} /></span>
      ))}
      <span className="font-medium text-slate-900">= {t(current ? "walletPage.statement.now" : "walletPage.statement.closing")} <Amount units={d.closingUnits} /></span>
      {current && held && <span>{t("walletPage.statement.held")}</span>}
    </div>
  );
}

function StatementRow({ item, total }: { item: StatementItem; total: bigint }) {
  const { t } = useLocaleText();
  const [expanded, setExpanded] = React.useState(false);
  const id = React.useId();
  const Icon = item.market === "token" ? KeyRound : item.market === "share" ? Share2 : item.market === "client" ? Monitor : ReceiptText;
  const href = item.targetId && ledgerHref({ ...item, targetId: item.targetId });
  const type = item.market === "token" ? t("walletPage.statement.key") : t(ledgerEntryKey(item.kind));
  const title = item.title || type;
  const refund = item.refundUnits !== "0" && t("walletPage.statement.refund", { amount: money(item.refundUnits) });
  const subtitle = [item.title && type, refund].filter(Boolean).join(" · ");
  const net = BigInt(item.netUnits);
  const width = total ? Number((net < 0n ? -net : net) * 10000n / total) / 100 : 0;
  const row = (
    <>
      <Icon className="size-4 shrink-0 text-slate-600" aria-hidden />
      <span className="grid min-w-0 flex-1 gap-0.5 text-left">
        <span className="truncate font-medium" title={title}>{title}</span>
        {subtitle && <span className="truncate text-xs text-slate-600" title={subtitle}>{subtitle}</span>}
      </span>
      <span className={cn("max-w-[45%] text-right font-semibold", net < 0n && "text-emerald-800")}>
        <Amount units={item.netUnits} />
      </span>
      {href && <ArrowUpRight className="size-4 shrink-0 text-slate-600" aria-hidden />}
      {item.models && <ChevronDown className={cn("size-4 shrink-0", expanded && "rotate-180")} aria-hidden />}
    </>
  );
  const layout = "flex w-full min-w-0 items-center gap-2 rounded-lg text-sm text-slate-900 sm:gap-3";
  const interactive = cn(layout, focus, "hover:bg-slate-50");
  return (
    <li className="grid min-w-0 gap-2">
      {href ? <a href={href} className={interactive}>{row}</a> : item.models ? (
        <button type="button" className={cn(interactive, "h-9")} aria-expanded={expanded} aria-controls={id}
          onClick={() => setExpanded(!expanded)}>
          {row}
        </button>
      ) : <div className={layout}>{row}</div>}
      <div className="ml-6 h-1 overflow-hidden rounded-full bg-slate-100 sm:ml-7" aria-hidden>
        <div className={cn("h-full rounded-full", net < 0n ? "bg-emerald-600" : "bg-sky-600")} style={{ width: `${width}%` }} />
      </div>
      {item.models && (
        <ul id={id} aria-label={t("walletPage.statement.models", { name: title })} hidden={!expanded}
          className="ml-6 space-y-1 rounded-lg bg-slate-50 p-3 text-xs leading-5 text-slate-700 sm:ml-7">
          {item.models.map(({ model, netUnits }) => (
            <li key={model ?? ""} className="flex justify-between gap-3">
              <span className="min-w-0 break-all">{model ? modelName(model) : t("walletPage.statement.otherModels")}</span>
              <Amount units={netUnits} />
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

function Items({ items }: { items: StatementItem[] }) {
  const { t } = useLocaleText();
  const [all, setAll] = React.useState(false);
  if (!items.length) return <p className="text-sm text-slate-600">{t("walletPage.statement.empty")}</p>;
  const total = items.reduce((sum, item) => {
    const net = BigInt(item.netUnits);
    return sum + (net < 0n ? -net : net);
  }, 0n);
  return (
    <>
      <ol className="grid min-w-0 grid-cols-1 gap-4">
        {(all ? items : items.slice(0, VISIBLE)).map((item, i) => (
          <StatementRow key={item.targetId ?? `${item.title}-${i}`} item={item} total={total} />
        ))}
      </ol>
      {items.length > VISIBLE && (
        <Button variant="ghost" size="sm" className={cn("h-9 justify-self-center", focus)} aria-expanded={all} onPress={() => setAll(!all)}>
          {all ? t("walletPage.statement.fewer") : t("walletPage.statement.more", { count: items.length - VISIBLE })}
        </Button>
      )}
    </>
  );
}

function Summary({ data, current }: { data: MarketWalletStatement; current: boolean }) {
  const { t } = useLocaleText();
  const { spend, previousNetUnits } = data;
  const delta = previousNetUnits === null ? null : BigInt(spend.netUnits) - BigInt(previousNetUnits);
  return (
    <div className="grid min-w-0 gap-1" aria-live="polite">
      <h3 className="flex flex-wrap items-center gap-x-2 text-xs font-semibold uppercase tracking-wide text-slate-600">
        {t(current ? "walletPage.statement.current" : "walletPage.statement.net")}
        <span className="font-normal normal-case tracking-normal">{current ? t("walletPage.statement.asOf") : "UTC"}</span>
      </h3>
      <strong className="text-3xl font-semibold tracking-tight text-slate-900"><Amount units={spend.netUnits} /></strong>
      <div className="flex flex-wrap gap-x-1.5 text-sm tabular-nums text-slate-600">
        {spend.count > 0 && <span>{t("walletPage.statement.paid", { paid: money(spend.grossUnits), refund: money(spend.refundUnits) })}</span>}
        {delta !== null && <span>{spend.count > 0 && "· "}{current ? t("walletPage.statement.previous", { amount: money(previousNetUnits!) }) : delta === 0n ? t("walletPage.statement.same") :
          t(delta > 0n ? "walletPage.statement.moreSpent" : "walletPage.statement.less", {
            amount: money((delta < 0n ? -delta : delta).toString()),
          })}</span>}
      </div>
    </div>
  );
}

export function WalletStatement({ version, held }: { version: number; held: boolean }) {
  const { t, locale } = useLocaleText();
  const currentMonth = new Date().toISOString().slice(0, 7);
  const [selected, setSelected] = React.useState("");
  const month = selected || currentMonth;
  const [data, setData] = React.useState<MarketWalletStatement>();
  const [failure, setFailure] = React.useState(false);
  const [retry, reload] = React.useReducer((n) => n + 1, 0);
  const [exporting, setExporting] = React.useState(false);
  const [exportError, setExportError] = React.useState<MessageKey>();

  React.useEffect(() => {
    const controller = new AbortController();
    setFailure(false);
    getWalletStatement(month, controller.signal).then((next) => {
      if (!controller.signal.aborted) setData(next);
    }).catch(() => {
      if (!controller.signal.aborted) setFailure(true);
    });
    return () => controller.abort();
  }, [month, version, retry]);

  if (!failure && !data?.months.length) return null;
  const ready = !failure && data?.month === month;
  const current = month === currentMonth;
  const months = [...new Set([currentMonth, ...(data?.months ?? []), month])];
  async function download() {
    setExportError(undefined);
    if (data && data.count > 100_000) {
      setExportError("walletPage.statement.limit");
      return;
    }
    setExporting(true);
    try {
      await downloadWalletStatement(month, locale, data?.count ?? 0);
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return;
      setExportError(e instanceof ApiError && e.code === "WALLET_CSV_LIMIT"
        ? "walletPage.statement.limit" : "walletPage.statement.exportError");
    } finally {
      setExporting(false);
    }
  }

  return (
    <section aria-label={t("walletPage.statement.net")} className="grid min-w-0 grid-cols-1 gap-5 rounded-2xl border border-slate-300 bg-card p-4 shadow-sm sm:p-6">
      <div className="flex min-w-0 flex-wrap items-start justify-between gap-4">
        {ready ? <Summary data={data} current={current} /> : failure ? (
          <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
            {t("walletPage.statement.loadError")}
            <Button size="sm" variant="outline" className={cn("h-9", focus)} onPress={reload}>{t("common.retry")}</Button>
          </div>
        ) : <p role="status" className="text-sm text-slate-600">{t("common.loading")}</p>}
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <select value={month} aria-label={t("walletPage.statement.month")} disabled={exporting}
            className={cn("h-9 rounded-lg border border-input bg-white px-2 text-sm tabular-nums text-slate-900", focus)}
            onChange={(event) => {
              setSelected(event.target.value === currentMonth ? "" : event.target.value);
              setExportError(undefined);
            }}>
            {months.map((m) => <option key={m} value={m}>{m}</option>)}
          </select>
          <Button size="sm" variant="outline" className={cn("h-9 border-slate-300", focus)}
            isDisabled={!ready || exporting} onPress={download}>
            <Download className="size-4" aria-hidden />{t("walletPage.statement.export")}
          </Button>
        </div>
      </div>
      {exportError && <Alert status="danger">{t(exportError)}</Alert>}
      {ready && <><Items key={month} items={data.items} /><BalanceCheck data={data} current={current} held={held} /></>}
    </section>
  );
}
