"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { cn } from "@/lib/utils";
import { heading } from "../token/common";
import { sub } from "./common";
import { departedReason } from "./messages";
import { money, quotaSize, remaining, type DepartedBuyer, type Offer, type Words } from "./model";

type Focus = { buyer?: string; buyerRow?: React.Ref<HTMLTableRowElement> };
type Columns<T> = [string, (row: T) => React.ReactNode][];

export function BuyerTable<T extends { id: string }>({ buyers, columns, buyer, buyerRow }: Focus & {
  buyers: T[]; columns: Columns<T>;
}) {
  return (
    <table className="mt-4 w-full text-left text-sm wrap-anywhere tabular-nums max-lg:block">
      <thead className="border-b border-slate-200 text-xs text-slate-600 max-lg:sr-only">
        <tr>
          {columns.map(([name]) => (
            <th key={name} scope="col" className="py-2 pr-3 text-right font-normal first:text-left last:pr-0">{name}</th>
          ))}
        </tr>
      </thead>
      <tbody className="max-lg:block">
        {buyers.map((s) => (
          <tr key={s.id} ref={s.id === buyer ? buyerRow : undefined} aria-current={s.id === buyer ? "true" : undefined}
            className={cn("border-b border-slate-200 last:border-b-0 max-lg:grid max-lg:grid-cols-2 max-lg:gap-2 max-lg:py-3", s.id === buyer && "ring-2 ring-inset ring-sky-200 max-lg:px-3 lg:[&>td:first-child]:pl-3 lg:[&>td:last-child]:pr-3")}>
            {columns.map(([name, cell]) => (
              <td key={name} className="min-w-0 first:col-span-2 first:text-left lg:py-2.5 lg:pr-3 lg:text-right lg:last:pr-0">
                <span aria-hidden className={cn(sub, "block lg:hidden")}>{name}</span>
                {cell(s)}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function DepartedBuyers({ rows, total, buyer, buyerRow, w, day }: Focus & {
  rows?: DepartedBuyer[]; total?: number; w: Words; day: (ms: number) => string;
}) {
  const title = React.useId();
  const [expanded, expand] = React.useState(false);
  if (!rows?.length) return null;
  const showAll = expanded || rows.some(row => row.id === buyer);
  const columns: Columns<DepartedBuyer> = [
    [w("买家", "Buyer"), s => <>
      <span title={s.buyerEmail} className="block lg:max-w-56 lg:truncate">{s.buyerEmail}</span>
      <span className={sub}>{quotaSize(s.whole, s.dailyUsd ?? 0, w)}</span>
    </>],
    [w("用了", "Time used"), s => remaining(s.endedMs - s.startedMs, w)],
    [w("离开", "Left"), s => day(s.endedMs)],
    [w("到手", "Earned"), s => <>
      {(!s.settling || BigInt(s.earnedUnits) > 0n) && money(s.earnedUnits)}
      {s.settling && <span className={cn(sub, "block")}>{w("结算中", "still settling")}</span>}
    </>],
    [w("退给买家", "Refunded"), s => money(s.refundedUnits)],
    [w("原因", "Reason"), s => departedReason(s, w)],
  ];
  return (
    <section className="mt-4 grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby={title}>
      <h4 id={title} className={heading}>
        {w("最近离开的买家", "Buyers who left")}<span className="ml-1.5 tabular-nums text-slate-400">{total ?? rows.length}</span>
      </h4>
      {(total ?? 0) > 50 && <p className={sub}>{w("只显示最近离开的 50 位买家", "Only the 50 most recent departures are shown")}</p>}
      <BuyerTable buyers={showAll ? rows : rows.slice(0, 3)} columns={columns} buyer={buyer} buyerRow={buyerRow} />
      {!showAll && rows.length > 3 && (
        <Button size="sm" variant="ghost" className="h-9 justify-self-start focus-visible:outline-offset-[-2px]" onPress={() => expand(true)}>
          {w(`全部 ${rows.length} 位`, `Show all ${rows.length}`)}
        </Button>
      )}
    </section>
  );
}

export function DepartureSummary({ offers, w }: { offers: Offer[]; w: Words }) {
  const recent = offers.filter(o => o.departed30d && o.departedIds?.length);
  if (!recent.length) return null;
  const buyers = recent.reduce((sum, o) => sum + (o.departed30d ?? 0), 0);
  return (
    <p className={cn(sub, "min-w-0 wrap-anywhere tabular-nums")}>
      {w(`近 30 天离开 ${buyers} 位买家：`, `${buyers} ${buyers === 1 ? "buyer" : "buyers"} left in the last 30 days · `)}
      {recent.slice(0, 3).map((o, i) => (
        <React.Fragment key={o.id}>
          {i > 0 && w("、", ", ")}
          <a className="rounded font-medium text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            href={shareMarketHref({ workspace: "selling", shareId: o.shareId }) + `&buyer=${encodeURIComponent(o.departedIds![0])}`}>
            {o.shareName || o.shareId}
          </a>
          {w(` ${o.departed30d} 位`, ` (${o.departed30d})`)}
        </React.Fragment>
      ))}
      {recent.length > 3 && w(`等 ${recent.length} 个`, ` and ${recent.length - 3} more`)}
    </p>
  );
}
