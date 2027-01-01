"use client";

import { ClaimStatus } from "../claims";
import * as React from "react";
import { ChevronRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import {
  date,
  modelName,
  money,
  money4,
  muted,
  Provider,
  useWords,
  type Ledger,
  type Order,
  type Summary,
} from "./common";
import { apiNames } from "./endpoints";
import { priceBadge } from "./pricing";
import { claimText, keyText, net, TONES } from "./order-text";

type Mode = "usage" | "earnings" | "audit";
type Names = Ledger["names"];

/** One grid for the header and every row. A phone folds it to two lines. */
const COLUMNS =
  "md:grid-cols-[3rem_minmax(0,1.3fr)_minmax(0,1fr)_4.5rem_8.5rem_6.5rem_1rem] md:items-center md:gap-x-4";

const tokens = (o: Order) => Object.values(o.usage ?? {}).reduce((n, v) => n + v, 0);

export const historyRow =
  "grid w-full grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-1 px-4 py-2.5 text-left outline-none transition-colors hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

/** Orders and conversations share the same local-day headings and row layout. */
export function HistoryTable<T>({ items, at, columns, stale, header, children }: {
  items: T[];
  at: (row: T) => number;
  columns: string;
  stale: boolean;
  header: React.ReactNode;
  children: (row: T) => React.ReactNode;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const dayOf = (ms: number) => new Date(ms).toDateString();
  const dayName = (ms: number) => {
    const text = new Date(ms).toLocaleDateString(locale, { month: "short", day: "numeric", weekday: "short" });
    if (dayOf(ms) === dayOf(Date.now())) return w("今天", "Today") + " · " + text;
    if (dayOf(ms) === dayOf(Date.now() - 86400000)) return w("昨天", "Yesterday") + " · " + text;
    return text;
  };
  const groups: { day: string; at: number; items: T[] }[] = [];
  for (const o of items) {
    const day = dayOf(at(o));
    if (groups.at(-1)?.day !== day) groups.push({ day, at: at(o), items: [] });
    groups.at(-1)!.items.push(o);
  }
  return (
    <div
      aria-busy={stale}
      className={
        "overflow-hidden rounded-xl border border-slate-300 bg-white text-sm transition-opacity motion-reduce:transition-none" +
        (stale ? " opacity-60" : "")
      }
    >
      <div
        aria-hidden
        className={"hidden border-b border-slate-200 px-4 py-2 text-xs text-slate-500 md:grid " + columns}
      >
        {header}
      </div>
      {groups.map((group) => (
        <section key={group.day} aria-label={dayName(group.at)}>
          <h4 className="border-b border-slate-200 bg-slate-50 px-4 py-1.5 text-xs font-medium text-slate-600">
            {dayName(group.at)}
          </h4>
          <ul className="divide-y divide-slate-200 [section:not(:last-child)>&]:border-b [section:not(:last-child)>&]:border-slate-200">
            {group.items.map(children)}
          </ul>
        </section>
      ))}
    </div>
  );
}

/** Orders grouped by local day, newest first. */
export function OrderTable({
  items,
  mode,
  labels,
  names,
  stale,
  select,
}: {
  items: Order[];
  mode: Mode;
  labels: Record<string, string>;
  names: Names;
  /** Rows of the previous filter, shown until the new ones arrive. */
  stale: boolean;
  select: (id: string) => void;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const seller = mode === "earnings";
  const admin = mode === "audit";
  const compact = new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 });
  const source = (o: Order) =>
    admin
      ? [o.buyer, o.seller].map((id) => (id ? (names?.[id] ?? id) : "—")).join(" → ")
      : seller
        ? ((o.shareId && names?.[o.shareId]) ?? o.shareId?.slice(0, 8) ?? "—")
        : keyText(w, o);
  return (
    <HistoryTable
      items={items}
      at={(o) => o.startedMs}
      columns={COLUMNS}
      stale={stale}
      header={<>
        <span>{w("时间", "Time")}</span>
        <span>{w("模型", "Model")}</span>
        <span>{admin ? w("买家 → 卖家", "Buyer → seller") : seller ? "Share" : "Key"}</span>
        <span className="text-right">{w("Token", "Tokens")}</span>
        <span>{w("状态", "Status")}</span>
        <span className="text-right">{seller ? w("净收益", "Net") : w("实付", "Paid")}</span>
        <span />
      </>}
    >
      {(o) => {
        const used = tokens(o);
        const note = o.claim
          ? <ClaimStatus claim={o.claim} fallback={claimText(w, o.claim)} />
          : o.payout && (seller || admin || o.payout === "refunded")
            ? labels[o.payout]
            : "";
        return (
          <li key={o.id}>
            <button onClick={() => select(o.id)} className={historyRow + " " + COLUMNS}>
              <span className="flex min-w-0 items-center gap-2 md:order-2">
                {o.supplier ? <Provider id={o.supplier} logoOnly /> : null}
                <span className="min-w-0 truncate font-medium text-slate-900" title={o.model}>
                  {modelName(o.model)}
                </span>
                <span className="hidden shrink-0 text-xs text-slate-500 lg:inline">
                  {apiNames[o.api ?? "responses"]}
                </span>
              </span>
              <span
                className="text-right font-medium tabular-nums text-slate-900 md:order-6"
                title={o.trialValueUnits != null && o.settledMs
                  ? w(`原价 ${money4(o.trialValueUnits)}，由卖家承担`, `Original price ${money4(o.trialValueUnits)}, covered by the seller`)
                  : o.settledMs ? net(o, seller) : undefined}
              >
                {o.trialValueUnits != null ? "$0.00" : o.settledMs ? net(o, seller, money4) : "—"}
                {o.verified === 0 && o.settledMs ? (
                  <small className="block text-[11px] leading-4 text-rose-700">{w("账差", "Mismatch")}</small>
                ) : null}
              </span>
              <span className="flex min-w-0 items-center gap-1.5 text-xs text-slate-600 md:contents">
                <span className="shrink-0 tabular-nums md:order-1">
                  {new Date(o.startedMs).toLocaleTimeString(locale, {
                    hour: "2-digit",
                    minute: "2-digit",
                    hour12: false,
                  })}
                </span>
                <span aria-hidden className="md:hidden">
                  ·
                </span>
                <span className="min-w-0 truncate md:order-3 md:text-xs md:text-slate-600" title={source(o)}>
                  {source(o)}
                </span>
                {used ? (
                  <span aria-hidden className="md:hidden">
                    ·
                  </span>
                ) : null}
                <span
                  className={
                    "shrink-0 tabular-nums md:order-4 md:text-right md:text-xs md:text-slate-600" +
                    (used ? "" : " max-md:hidden")
                  }
                  title={used ? used.toLocaleString() + " Token" : undefined}
                >
                  {used ? compact.format(used) : "—"}
                </span>
              </span>
              <span className={"flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 md:order-5 md:justify-start " +
                (o.claim ? "max-md:col-span-2" : "justify-end")}>
                <StatusChip tone={TONES[o.status] ?? "idle"}>{labels[o.status] ?? o.status}</StatusChip>
                {o.trialValueUnits != null ? (
                  <small className="text-xs leading-4 text-slate-700">{seller ? w("试用 · 无收入", "Trial · No income") : w("试用", "Trial")}</small>
                ) : null}
                {note ? (
                  <small className={"min-w-0 text-[11px] leading-4 [overflow-wrap:anywhere] " + (o.claim ? "line-clamp-2 text-amber-800" : "text-slate-600")}>
                    {note}
                  </small>
                ) : null}
              </span>
              <ChevronRight aria-hidden className="hidden size-4 text-slate-400 md:order-7 md:block" />
              {!seller && !admin && o.requestedModel && (
                <span className="col-span-full min-w-0 text-xs leading-5 text-slate-600 [overflow-wrap:anywhere] md:order-8">
                  {w(`${o.requestedModel} 没货，改用 ${o.model}`, `${o.requestedModel} was unavailable, used ${o.model}`)}
                </span>
              )}
            </button>
          </li>
        );
      }}
    </HistoryTable>
  );
}

/** The chart in numbers, with what the chart cannot show. */
export function ModelTotals({ rows, mode, names }: { rows: Summary[]; mode: Mode; names: Names }) {
  const w = useWords();
  const seller = mode !== "usage";
  const { locale } = useLocaleText();
  const since = (ms: number) => new Date(ms).toLocaleDateString(locale, { month: "short", day: "numeric" });
  const percent = (part: number, whole: number) => (whole ? ((100 * part) / whole).toFixed(1) + "%" : "—");
  const amount = (units: string) => <span title={money(units)}>{money4(units)}</span>;
  const columns: [string, (r: Summary) => React.ReactNode][] = [
    [w("今日", "Today"), (r) => amount(r.todayUnits)],
    [w("本月", "Month"), (r) => amount(r.monthUnits)],
    [w("请求", "Requests"), (r) => r.requests.toLocaleString()],
    [w("成功率", "Success"), (r) => percent(r.successes, r.requests)],
    [w("缓存命中", "Cache hits"), (r) => percent(r.cacheReads, r.inputs)],
    ...(seller
      ? ([[w("短收", "Shortfall"), (r) => (r.shortfalls ? r.shortfalls + " · " + money(r.shortfallUnits) : "—")]] as [
          string,
          (r: Summary) => React.ReactNode,
        ][])
      : []),
    ...(mode === "audit"
      ? ([
          [w("停止 / 断开", "Stops / drops"), (r) => r.cancelled + " / " + r.dropped],
          [w("最早冻结", "Oldest hold"), (r) => date(r.unsettledSince)],
        ] as [string, (r: Summary) => React.ReactNode][])
      : []),
  ];
  return (
    <div className="min-w-0 overflow-x-auto">
      <table className="w-full whitespace-nowrap text-xs tabular-nums text-slate-700">
        <thead className="text-slate-500 max-sm:sr-only">
          <tr>
            <th scope="col" className="py-1.5 pr-4 text-left font-normal">
              {w("模型", "Model")}
            </th>
            {columns.map(([label]) => (
              <th key={label} scope="col" className="py-1.5 pl-4 text-right font-normal">
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr
              key={r.model + r.shareId}
              className="border-t border-slate-200 max-sm:flex max-sm:flex-wrap max-sm:gap-x-3 max-sm:gap-y-0.5 max-sm:py-2"
            >
              <th
                scope="row"
                className="py-2 pr-4 text-left font-medium text-slate-900 max-sm:basis-[60%] max-sm:grow max-sm:p-0"
                title={r.model}
              >
                {modelName(r.model)}
                {!seller && r.priceChange && (
                  <span className="block whitespace-normal text-xs font-normal leading-5 text-slate-600">
                    {priceBadge(r.priceChange.fromPpm, w)} → {priceBadge(r.priceChange.toPpm, w)}
                    {w(`，${since(r.priceChange.sinceMs)}起`, `, since ${since(r.priceChange.sinceMs)}`)}
                  </span>
                )}
                {r.shareId ? (
                  <span className={"block font-normal " + muted}>{names?.[r.shareId] ?? r.shareId.slice(0, 8)}</span>
                ) : null}
              </th>
              {columns.map(([label, cell], i) => (
                <td
                  key={label}
                  className={
                    "py-2 pl-4 text-right max-sm:p-0 " +
                    // A phone keeps this month beside the name and names the rest below.
                    (i === 1 ? "max-sm:font-medium max-sm:text-slate-900" : "max-sm:order-1 max-sm:text-slate-600")
                  }
                >
                  {i === 1 ? null : (
                    <span aria-hidden className="sm:hidden">
                      {label}{" "}
                    </span>
                  )}
                  {cell(r)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
