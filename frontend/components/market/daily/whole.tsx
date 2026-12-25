"use client";
/* A Share rented out as one: a fixed price, no daily quota, one renter. */
import * as React from "react";
import { cn } from "@/lib/utils";
import { field } from "@/components/market/token/common";
import { discountText, label, sub, Tag, useClock, useWords } from "./common";
import { money, MONTH_USD_MAX, monthPrice, rateOfMonth, used, usedUp, valueRate, type Capacity, type Rental, type Words } from "./model";

/** What the account can roughly serve, and what that makes of the price. */
export function Estimate({ rate, capacity }: { rate: number; capacity: Capacity | null }) {
  const w = useWords();
  if (!capacity) return <span className={sub}>{w("容量还没有估算", "Not measured yet")}</span>;
  return (
    <span className="text-sm tabular-nums text-slate-700">
      {w("约 ", "About ")}
      <b className="font-semibold text-slate-900">${capacity.dailyUsd.toLocaleString("en-US")}</b>
      {w("/天（估算）", " a day (estimate)")}
      <span className={cn(sub, "block")}>{w(`用满约合官方价 ${discountText(valueRate(rate, capacity), w)}`, `About ${discountText(valueRate(rate, capacity), w)} if used up`)}</span>
    </span>
  );
}

export function PrivateRecord({ days }: { days: number }) {
  const w = useWords();
  return days ? <Tag tone="warn">{w(`近 90 天私用 ${days} 次`, `Used privately on ${days} days`)}</Tag> : null;
}

export const windowName = (name: string, w: Words) =>
  name === "five_hour" ? w(" 5 小时", "5-hour") : name === "seven_day" ? w("每周", "weekly") : w("每月", "monthly");

/** The provider's own limits: nobody can go past them, so they are no fault. */
export function Limits({ rental, now }: { rental: Rental; now: number }) {
  const w = useWords();
  const clock = useClock();
  const windows = rental.today?.windows ?? [];
  if (!windows.length) return null;
  const full = usedUp(windows, now);
  return (
    <div className="grid gap-2">
      {windows.map((window) => {
        const part = Math.min(100, window.usedMilli / 10);
        return (
          <div key={window.name} className="grid gap-1">
            <p className={cn(sub, "flex justify-between gap-3 tabular-nums")}>
              <span>{w(`官方${windowName(window.name, w)}限额`, `Official ${windowName(window.name, w)} limit`)}</span>
              <span>
                {w(`已用 ${Math.round(part)}%`, `${Math.round(part)}% used`)}
                {window.resetsAtMs ? w(`，${clock.at(window.resetsAtMs)} 重置`, `, resets ${clock.at(window.resetsAtMs)}`) : null}
              </span>
            </p>
            <div role="progressbar" aria-label={w(`官方${windowName(window.name, w)}限额已用`, `Official ${windowName(window.name, w)} limit used`)} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(part)} className="h-1.5 overflow-hidden rounded-full bg-slate-200">
              <span className={cn("block h-full rounded-full", part >= 90 ? "bg-amber-500" : "bg-accent")} style={{ width: `${part}%` }} />
            </div>
          </div>
        );
      })}
      {full ? (
        <p role="status" className="text-xs leading-5 text-amber-800">
          {w(`官方${windowName(full.name, w)}限额已用完`, `The official ${windowName(full.name, w)} limit is used up`)}
          {full.resetsAtMs ? w(`，${clock.at(full.resetsAtMs)} 重置。`, ` until ${clock.at(full.resetsAtMs)}.`) : w("。", ".")}
          {w("这不算中断。", " This does not count as downtime.")}
        </p>
      ) : null}
    </div>
  );
}

/** Both sides read the same figure. */
export function selfUse(rental: Rental, w: Words) {
  const spent = used(rental.today?.selfPicos);
  const allowance = used(rental.allowancePicos);
  return `$${spent.toFixed(2)} / $${allowance}` + (spent >= allowance ? w("，已超出", ", over") : "");
}

export function usePrice(initial: number | null) {
  const [text, setText] = React.useState(initial === null ? "" : String(monthPrice(initial)));
  return { text, setText, rate: rateOfMonth(text) };
}

export function PriceField({ prefix, price, capacity }: { prefix: string; price: ReturnType<typeof usePrice>; capacity: Capacity | null }) {
  const w = useWords();
  const { rate, text } = price;
  const exact = rate !== null && monthPrice(rate) === Number(text);
  return (
    <div className="grid gap-2">
      <label htmlFor={prefix + "-price"} className={label}>{w("30 天一共多少钱", "Price for 30 days")}</label>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="inline-flex items-center gap-2 text-sm text-slate-700">
          $
          <input
            id={prefix + "-price"}
            className={cn(field, "h-10 w-28 text-base tabular-nums")}
            inputMode="decimal"
            autoComplete="off"
            aria-invalid={!!text && rate === null}
            aria-describedby={prefix + "-price-hint"}
            value={text}
            onChange={(event) => price.setText(event.target.value.replace("。", ".").replace(/[^\d.]/g, ""))}
          />
        </span>
        <span id={prefix + "-price-hint"} className={cn(sub, "tabular-nums", text && rate === null && "text-rose-700")}>
          {rate === null
            ? w(`填 0.3 到 ${MONTH_USD_MAX} 之间`, `Between 0.3 and ${MONTH_USD_MAX}`)
            : w(`每天 $${(rate / 100).toFixed(2)}`, `$${(rate / 100).toFixed(2)} a day`) + (exact ? "" : w(`，按天取整后 30 天是 $${monthPrice(rate).toFixed(2)}`, `, which makes $${monthPrice(rate).toFixed(2)} for 30 days`))}
        </span>
      </div>
      {capacity ? (
        <p className={cn(sub, "tabular-nums")}>
          {w(`参考：这个账号每天大约有 $${capacity.dailyUsd.toLocaleString("en-US")} 额度`, `For reference: this account can serve about $${capacity.dailyUsd.toLocaleString("en-US")} a day`)}
          {rate === null ? w("。", ".") : w(`，用满约合官方价 ${discountText(valueRate(rate, capacity), w)}。`, `, so about ${discountText(valueRate(rate, capacity), w)} if used up.`)}
        </p>
      ) : null}
    </div>
  );
}

export const violationText = (source: string, w: Words) =>
  source === "official" ? w("在官方应用里使用", "used in the official app") : w("自用超过自查额度", "used beyond the self-check allowance");
export const priceOf = (units: string | bigint, w: Words) => w(`${money(units)}/30 天`, `${money(units)} for 30 days`);
