"use client";

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ArrowUpRight, ChevronRight, Copy, Download, Search } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { financeDeskHref, perpayOrderHref } from "@/lib/finance-navigation";
import { chainTransactionUrl } from "@/lib/market-explorer";
import {
  downloadReceipts, getEntries, getReceipts, presetPeriod, presets, receiptHref, receiptPeriod, searchReceipts, zoneLabel,
  type Cost, type Group, type Matches, type Period, type Receipts, type Totals,
} from "@/lib/market-finance-receipts";
import { formatMinorUsd as usd, formatWalletUnits } from "@/lib/market-wallet-money";
import { codeLabel, ownerDateText, ownerErrorText } from "./market-finance-shared";

type Translate = ReturnType<typeof useLocaleText>["t"];
const heading = "text-xs font-semibold uppercase tracking-wide text-slate-500";
const field = "h-9 min-w-0 rounded-lg border border-input bg-white px-2.5 text-sm focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const link = "break-all text-accent underline-offset-2 hover:underline focus-visible:outline-offset-[-2px]";
const MAX_LISTED = 20;
const pendingHref: Record<string, string> = {
  perpay: perpayOrderHref("review"),
  binance_pay: "/settings/?section=payment_channels#binance-pay",
};
const empty = "rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500";

function channel(chain: string, t: Translate) {
  if (chain === "perpay") return t("settings.receipts.alipay");
  if (chain === "binance_pay") return t("settings.receipts.binance");
  if (chain === "unmatched") return t("settings.receipts.unmatched");
  return chain && chain !== "dujiaopay" ? `DujiaoPay · ${chain}` : "DujiaoPay";
}

function OrderLink({ id }: { id: string }) {
  return <a className={link} href={financeDeskHref("cases", id)}>{id}</a>;
}

export function CreditInfo({ id, reversedMinor }: { id: string; reversedMinor: number }) {
  const { t, locale } = useLocaleText();
  const [order, setOrder] = React.useState<Matches[number]>();
  const [error, setError] = React.useState("");
  React.useEffect(() => {
    let active = true;
    searchReceipts({ orderId: id }).then(([item]) => {
      if (active) setOrder(item);
    }).catch(cause => { if (active) setError(ownerErrorText(t, cause)); });
    return () => { active = false; };
  }, [id, t]);
  if (error) return <Alert status="danger"><MoneyError>{error}</MoneyError></Alert>;
  return <p className="mt-1 break-words text-sm text-slate-700">
    {order?.creditedAt ? t("settings.receipts.credited", {
      time: ownerDateText(order.creditedAt, locale), amount: usd(order.creditMinor),
      method: t(order.manual ? "settings.receipts.manual" : "settings.receipts.auto"), reversed: usd(reversedMinor),
    }) : t(order ? "settings.receipts.noPosting" : "common.loading")}
  </p>;
}

function ReceiptSearch({ owner }: { owner: boolean }) {
  const { locale, t } = useLocaleText();
  const [term, setTerm] = React.useState("");
  const [matches, setMatches] = React.useState<Matches>();
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (busy) return;
    setError("");
    setMatches(undefined);
    if ([...term.trim()].length < 3) return setError(t("settings.receipts.short"));
    setBusy(true);
    try { setMatches(await searchReceipts({ q: term.trim() })); }
    catch (cause) { setError(ownerErrorText(t, cause)); }
    finally { setBusy(false); }
  }
  return <section className="grid min-w-0 gap-2">
    <form className="flex min-w-0 flex-wrap items-center gap-2" onSubmit={submit}>
      <label htmlFor="receipt-search" className={heading}>{t("settings.receipts.allDates")}</label>
      <input id="receipt-search" type="search" className={field + " flex-1 basis-48"} value={term} disabled={busy}
        autoComplete="off" maxLength={320} placeholder={t("settings.receipts.placeholder")}
        onChange={e => { setTerm(e.target.value); setError(""); setMatches(undefined); }} />
      <Button className="h-9" type="submit" size="sm" variant="primary" isDisabled={busy || !term.trim()}>
        <Search className="size-4" />{t("settings.receipts.search")}
      </Button>
    </form>
    <p className="text-xs leading-5 text-slate-600">{t("settings.receipts.help")}{owner && t("settings.receipts.ownerHelp")}</p>
    {error && <Alert status="danger" role="alert"><MoneyError>{error}</MoneyError></Alert>}
    {busy && <p role="status">{t("common.loading")}</p>}
    {matches && (matches.length ? <ul className="min-w-0 divide-y rounded-xl border bg-white px-3">
      {matches.map(m => <li key={m.orderId} className="grid min-w-0 gap-1 py-3 text-sm">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3">
          <OrderLink id={m.orderId} />
          <strong>{usd(m.grossMinor)}</strong>
          <span>{codeLabel(t, "marketWallet.status.", m.status)}</span>
          {m.buyerMatch && <span className="font-medium text-amber-800">{t("settings.receipts.unverified")}</span>}
        </div>
        <p className="break-all text-xs text-slate-600">{m.email} · {ownerDateText(m.createdAt, locale)}</p>
      </li>)}
    </ul> : <p className={empty}>{t("settings.receipts.none")}</p>)}
  </section>;
}

function Reference({ value, href }: { value: string; href?: string | null }) {
  const { t } = useLocaleText();
  const [notice, setNotice] = React.useState("");
  async function copy() {
    try { await navigator.clipboard.writeText(value); setNotice(t("marketWallet.copied")); }
    catch { setNotice(t("common.copyFailed")); }
  }
  return <div className="flex min-w-0 flex-wrap items-center gap-1 text-xs">
    {href ? <a className={link} href={href} target="_blank" rel="noopener noreferrer">{value}<ArrowUpRight className="inline size-3" /></a>
      : <span className="break-all font-mono">{value}</span>}
    <Button size="sm" variant="ghost" isIconOnly className="h-9 w-9" aria-label={t("common.copy")} onPress={() => void copy()}><Copy className="size-4" /></Button>
    <span role="status">{notice}</span>
  </div>;
}

function Entries({ period, date, group }: { period: Period; date: string; group: Group }) {
  const { locale, t } = useLocaleText();
  const [page, setPage] = React.useState<Awaited<ReturnType<typeof getEntries>>>();
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(true);
  const load = React.useCallback(async (cursor?: string) => {
    setBusy(true);
    setError("");
    try {
      const next = await getEntries(period, date, group, cursor);
      setPage(old => cursor && old ? { ...next, items: [...old.items, ...next.items] } : next);
    } catch (cause) { setError(ownerErrorText(t, cause)); }
    finally { setBusy(false); }
  }, [period, date, group, t]);
  React.useEffect(() => { void load(); }, [load]);
  return <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-2 text-sm">
    <h5 className="font-semibold">{date} · {channel(group.chain, t)} {group.currency}</h5>
    <ul className="grid min-w-0 divide-y divide-slate-300">
      {page?.items.map((row, i) => <li key={i} className="grid min-w-0 gap-1 py-3">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3">
          <OrderLink id={row.orderId} />
          <time dateTime={row.time}>{new Date(row.time).toLocaleString(locale)}</time>
          <span className="break-all">{row.email ?? "—"}</span>
          {row.reversedMinor === 0 && <span>{t(row.manual ? "settings.receipts.manual" : "settings.receipts.auto")}</span>}
        </div>
        <p className="break-words tabular-nums">
          {row.reversedMinor > 0 ? t("settings.receipts.reversal", { amount: usd(row.reversedMinor) })
            : t("settings.receipts.entry", { original: row.original ? row.original + " " + group.currency : "—",
              amount: usd(row.creditMinor), cost: usd(row.estimatedCostMinor) })}
          {" · "}{t("settings.receipts.returned", { amount: usd(row.totalReversedMinor) })}
        </p>
        {row.originalOrderId && <p>{t("settings.receipts.originalOrder")} <OrderLink id={row.originalOrderId} /></p>}
        {row.gatewayId && <Reference value={row.gatewayId} />}
        {row.hash && <Reference value={row.hash} href={chainTransactionUrl(group.chain, row.hash)} />}
      </li>)}
    </ul>
    {error && <Alert status="danger"><MoneyError>{error}</MoneyError></Alert>}
    {busy ? <p role="status">{t("common.loading")}</p> : (error || page?.nextCursor) &&
      <Button size="sm" className="h-9 justify-self-start" variant="outline" onPress={() => void load(page?.nextCursor ?? undefined)}>
        {t(error ? "common.reload" : "settings.marketFinance.casesLoadMore")}
      </Button>}
  </section>;
}

const amounts = ["grossMinor", "creditMinor", "feeMinor", "reversedMinor"] as const;
function UsdCells({ totals }: { totals: Totals }) {
  return amounts.map(key => <td key={key} className="px-3 py-2">{usd(totals[key])}</td>);
}

/** Paid by the platform itself, so never part of the receipts above it. */
function CostRows({ costs, t }: { costs: Cost[]; t: Translate }) {
  if (!costs.length) return null;
  return <dl className="grid min-w-0 gap-1 rounded-lg border border-slate-300 bg-slate-50 px-3 py-2 text-sm">
    {costs.map(cost => <div key={cost.kind} className="flex min-w-0 flex-wrap justify-between gap-x-3">
      <dt>{t(`settings.receipts.cost.${cost.kind}`)} · {t("settings.receipts.entries", { n: cost.count })}</dt>
      <dd className="font-medium tabular-nums">{formatWalletUnits(cost.units)}</dd>
    </div>)}
  </dl>;
}

function DayTable({ date, groups, period, t }: Receipts["days"][number] & { period: Period; t: Translate }) {
  const [selected, select] = React.useState<Group>();
  if (!groups.length) return <p className={empty}>{t("settings.receipts.empty")}</p>;
  return <div className="grid min-w-0 gap-2">
    <div className="min-w-0 overflow-x-auto rounded-lg border bg-white">
      <table className="w-full whitespace-nowrap text-right text-sm tabular-nums">
        <thead className="bg-slate-50 text-xs text-slate-600">
          <tr>{(["channel", "count", "original", ...amounts] as const).map(key =>
            <th key={key} scope="col" className="px-3 py-3 font-medium first:text-left">{t(`settings.receipts.${key}`)}</th>)}</tr>
        </thead>
        <tbody className="divide-y">{groups.map(g => {
          const open = selected === g;
          const toggle = () => select(open ? undefined : g);
          return <tr key={g.chain + "/" + g.token} className="cursor-pointer hover:bg-slate-50" onClick={toggle}>
            <th scope="row" className="px-1 py-1 text-left">
              <button type="button" className="inline-flex h-9 items-center gap-1 px-2 font-medium text-accent focus-visible:outline-offset-[-2px]"
                aria-expanded={open} onClick={e => { e.stopPropagation(); toggle(); }}>
                <ChevronRight className={open ? "size-4 rotate-90" : "size-4"} />{channel(g.chain, t)} {g.currency}
              </button>
            </th>
            <td className="px-3 py-2">{g.totals.count}</td>
            <td className="px-3 py-2">{g.original ?? "—"}{g.missing > 0 && t("settings.receipts.missing", { n: g.missing })}</td>
            <UsdCells totals={g.totals} />
          </tr>;
        })}</tbody>
      </table>
    </div>
    {selected && <Entries key={selected.chain + "/" + selected.token} group={selected} date={date} period={period} />}
  </div>;
}

export function ReceiptSummary({ data, period, owner, t }: { data: Receipts; period: Period; owner: boolean; t: Translate }) {
  return <div className="grid min-w-0 gap-3">
    {data.pending.length > 0 && <section className="grid min-w-0 gap-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-950">
      <h3 className="font-semibold">{t("settings.receipts.pending")}</h3>
      {data.pending.map(row => {
        const label = <>{channel(row.chain, t)} {row.currency} · {t("settings.receipts.entries", { n: row.count })}
          {row.original && <> · <strong>{row.original} {row.currency}</strong>{row.missing > 0 && t("settings.receipts.missing", { n: row.missing })}</>}</>;
        const href = row.chain === "unmatched" ? financeDeskHref("cases") + "&code=gateway_orphan_paid_order"
          : owner ? pendingHref[row.chain] : undefined;
        return <div key={row.chain + row.currency} className="min-w-0 break-words">
          {href ? <a className={link} href={href}>{label}</a> : label}
          {row.orders.slice(0, MAX_LISTED).map(id => <div key={id}><OrderLink id={id} /></div>)}
          {row.orders.length > MAX_LISTED && <a className={link} href={financeDeskHref("cases")}>{t("settings.receipts.allCases")}</a>}
        </div>;
      })}
    </section>}
    {data.days.map((day, index) => data.days.length === 1
      ? <DayTable key={day.date} {...day} period={period} t={t} />
      : <details key={day.date} open={index === 0} className="min-w-0 border-b pb-2">
        <summary className="cursor-pointer py-2 text-sm font-semibold tabular-nums">{day.date} · {t("settings.receipts.entries", { n: day.groups.reduce((n, g) => n + g.totals.count, 0) })}</summary>
        <div className="grid min-w-0 gap-2"><DayTable {...day} period={period} t={t} /><CostRows costs={day.costs} t={t} /></div>
      </details>)}
    <section className="grid min-w-0 gap-3 rounded-xl border bg-slate-50 p-4">
      <h3 className={heading}>{t("settings.receipts.total")} · {t("settings.receipts.entries", { n: data.total.count })}</h3>
      <dl className="grid min-w-0 grid-cols-2 gap-3 tabular-nums lg:grid-cols-5">
        {([...amounts, "net"] as const).map(key => <div key={key} className="min-w-0">
          <dt className="text-xs text-slate-600">{t(`settings.receipts.${key}`)}</dt>
          <dd className="break-all font-semibold">{usd(key === "net" ? data.total.grossMinor - data.total.reversedMinor : data.total[key])}</dd>
        </div>)}
      </dl>
      {data.costs.length > 0 && <>
        <h4 className="text-xs text-slate-600">{t("settings.receipts.costs")}</h4>
        <CostRows costs={data.costs} t={t} />
      </>}
    </section>
  </div>;
}

function readPeriod() {
  const q = new URLSearchParams(window.location.search);
  return receiptPeriod(q.get("from") ?? "", q.get("to") ?? "", q.get("offset") ?? undefined) ?? presetPeriod("today");
}

export function MarketFinanceReceipts({ owner, refreshKey }: { owner: boolean; refreshKey: number }) {
  const { t, locale } = useLocaleText();
  const [period, setPeriod] = React.useState(readPeriod);
  const [dates, setDates] = React.useState(period);
  const [data, setData] = React.useState<Receipts>();
  const [error, setError] = React.useState("");
  const [saving, setSaving] = React.useState(false);
  const custom = receiptPeriod(dates.from, dates.to);
  React.useEffect(() => {
    const restore = () => {
      const range = readPeriod();
      setPeriod(range);
      setDates(range);
    };
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  }, []);
  React.useEffect(() => {
    let active = true;
    window.history.replaceState(window.history.state, "", receiptHref(period));
    setError("");
    setData(undefined);
    getReceipts(period).then(value => { if (active) setData(value); })
      .catch(cause => { if (active) setError(ownerErrorText(t, cause)); });
    return () => { active = false; };
  }, [period, refreshKey, t]);

  function change(next: Period) {
    if (receiptHref(next) === receiptHref(period)) { setDates(period); return; }
    window.history.pushState(window.history.state, "", receiptHref(next));
    setPeriod(next);
    setDates(next);
  }
  async function download() {
    if (!data || saving) return;
    setSaving(true);
    setError("");
    try { await downloadReceipts(period, locale, data.total.count); }
    catch (cause) { if (!(cause instanceof Error && cause.name === "AbortError")) setError(ownerErrorText(t, cause)); }
    finally { setSaving(false); }
  }
  const tooMany = !!data && data.total.count > 100000;
  return <div className="grid min-w-0 gap-4">
    <ReceiptSearch owner={owner} />
    <section className="grid min-w-0 gap-2 border-t pt-4">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 className={heading}>{t("settings.wallet.desk.receipts")}</h3>
        {presets.map(key => {
          const range = presetPeriod(key);
          const active = receiptHref(period) === receiptHref(range);
          return <button key={key} type="button" aria-pressed={active} onClick={() => change(range)}
            className={`h-9 rounded-lg px-2.5 text-xs transition-colors focus-visible:outline-offset-[-2px] ${active
              ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200"}`}>
            {t(`settings.receipts.${key}`)}
          </button>;
        })}
        {owner && <Button size="sm" className="h-9 sm:ml-auto" variant="outline" isDisabled={!data?.total.count || saving || tooMany}
          onPress={() => void download()}><Download className="size-4" />{t("settings.receipts.export")}</Button>}
      </div>
      <form className="flex min-w-0 flex-wrap items-center gap-2" onSubmit={e => { e.preventDefault(); if (custom) change(custom); }}>
        <span className="text-xs text-slate-600">{t("settings.receipts.custom")}</span>
        {(["from", "to"] as const).map(key => <label key={key} className="flex min-w-0 items-center gap-1 text-xs">
          {t(`settings.receipts.${key}`)}
          <input type="date" value={dates[key]} required className={field}
            onChange={e => setDates({ ...dates, [key]: e.target.value })} />
        </label>)}
        <Button type="submit" variant="outline" size="sm" className="h-9" isDisabled={!custom}>{t("common.apply")}</Button>
      </form>
      {!custom && <p role="alert" className="text-sm text-rose-700">{t("settings.receipts.invalid")}</p>}
      <p className="text-xs leading-5 text-slate-600">
        {period.from}{period.from !== period.to && " – " + period.to} · {t("settings.receipts.zone", { zone: zoneLabel(period.offset) })}
        {t("settings.receipts.note")}
      </p>
      {owner && tooMany && <Alert status="warning">{t("settings.receipts.limit")}</Alert>}
    </section>
    {error && <Alert status="danger" role="alert"><MoneyError>{error}</MoneyError></Alert>}
    {data ? <ReceiptSummary data={data} period={period} t={t} owner={owner} /> : !error && <p role="status">{t("common.loading")}</p>}
  </div>;
}
