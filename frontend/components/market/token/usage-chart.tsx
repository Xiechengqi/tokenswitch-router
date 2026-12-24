"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { heading, modelName, money, muted, useWords } from "./common";
import { axisTop, type Day, type Series } from "./trend";

/** Money per UTC day, stacked by model. Choosing a model filters the page around it. */
export function UsageChart({
  days,
  series,
  model,
  choose,
  label,
  note,
}: {
  days: Day[];
  series: Series[];
  /** The model the order list is filtered by. */
  model: string;
  choose: (model: string) => void;
  label: string;
  note?: string;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const [active, point] = React.useState<number>();
  const top = axisTop(days.reduce((max, d) => (d.total > max ? d.total : max), 0n));
  const total = days.reduce((n, d) => n + d.total, 0n);
  const day = (n: number, options: Intl.DateTimeFormatOptions) =>
    new Date(n * 86400000).toLocaleDateString(locale, { timeZone: "UTC", ...options });
  const percent = (units: bigint) => Number((units * 10000n) / top) / 100;
  const shown = active === undefined ? undefined : days[active];
  const legend = [
    ...series.filter((s) => days.some((d) => d.parts.some((p) => p.model === s.model))),
    ...(days.some((d) => d.parts.some((p) => !p.model)) ? [{ model: "", color: "#94a3b8" }] : []),
  ];
  const nameOf = (id: string) => (id ? modelName(id) : w("其他", "Other"));
  const dim = (id: string) => (model && model !== id ? " opacity-25" : "");
  return (
    <figure className="grid min-w-0 gap-3 rounded-xl border border-slate-300 bg-white p-4">
      <figcaption className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
        <span className={heading}>
          {label}
          {note ? <span className="ml-1.5 font-normal normal-case text-slate-600">{note}</span> : null}
        </span>
        <span className="text-sm font-semibold tabular-nums text-slate-900">{money(total)}</span>
      </figcaption>
      <div className="grid min-w-0 grid-cols-[auto_minmax(0,1fr)] gap-x-2">
        <div aria-hidden className="relative h-40 text-right text-[11px] leading-none tabular-nums text-slate-500">
          {/* Sizes the column; the labels sit on their lines. */}
          <span className="invisible block h-0 overflow-hidden">{money(top)}</span>
          <span className="invisible block h-0 overflow-hidden">{money(top / 2n)}</span>
          <span className="absolute right-0 top-0 -translate-y-1/2">{money(top)}</span>
          <span className="absolute right-0 top-1/2 -translate-y-1/2">{money(top / 2n)}</span>
          <span className="absolute bottom-0 right-0 translate-y-1/2">$0</span>
        </div>
        <div
          role="group"
          tabIndex={0}
          aria-label={
            label +
            w("，共 ", ", total ") +
            money(total) +
            w("。用左右方向键逐日查看。", ". Use the arrow keys to read each day.")
          }
          className="relative h-40 min-w-0 rounded outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onPointerLeave={(e) => e.pointerType === "mouse" && point(undefined)}
          onBlur={() => point(undefined)}
          onKeyDown={(e) => {
            const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
            if (e.key === "Escape") point(undefined);
            if (!step) return;
            e.preventDefault();
            point(Math.min(days.length - 1, Math.max(0, (active ?? days.length - (step < 0 ? 0 : 1)) + step)));
          }}
        >
          {[0, 50, 100].map((y) => (
            <span
              key={y}
              aria-hidden
              className={"absolute inset-x-0 border-t " + (y === 100 ? "border-slate-300" : "border-slate-200")}
              style={{ top: y + "%" }}
            />
          ))}
          <div aria-hidden className="absolute inset-0 flex">
            {days.map((d, i) => (
              <span
                key={d.day}
                className={"flex h-full min-w-0 flex-1 justify-center" + (i === active ? " bg-slate-100" : "")}
                onPointerEnter={() => point(i)}
                onPointerDown={() => point(i)}
              >
                {/* Bottom up. A white gap separates the parts and only the top is rounded. */}
                <span className="flex h-full w-[min(70%,20px)] flex-col-reverse gap-0.5 overflow-hidden">
                  {d.parts.map((p, n) => (
                    <span
                      key={p.model}
                      className={
                        "block min-h-0.5 shrink-0 transition-opacity motion-reduce:transition-none" +
                        (n === d.parts.length - 1 ? " rounded-t" : "") +
                        dim(p.model)
                      }
                      style={{ height: `calc(${percent(p.units)}% - ${n ? 2 : 0}px)`, background: p.color }}
                    />
                  ))}
                </span>
              </span>
            ))}
          </div>
          {shown && active !== undefined ? (
            <div
              role="status"
              className="pointer-events-none absolute top-0 z-10 grid w-max max-w-[min(17rem,90%)] gap-1 rounded-lg border border-slate-300 bg-white px-3 py-2 text-xs shadow-lg"
              style={{
                left: ((active + 0.5) / days.length) * 100 + "%",
                transform: `translateX(-${(active / (days.length - 1)) * 100}%)`,
              }}
            >
              <span className="flex items-baseline justify-between gap-4">
                <span className="text-slate-600">
                  {day(shown.day, { month: "short", day: "numeric", weekday: "short" })}
                </span>
                <b className="font-semibold tabular-nums text-slate-900">{money(shown.total)}</b>
              </span>
              {[...shown.parts].reverse().map((p) => (
                <span key={p.model} className="flex min-w-0 items-center gap-1.5">
                  <span className="size-2 shrink-0 rounded-sm" style={{ background: p.color }} />
                  <span className="min-w-0 flex-1 truncate text-slate-700">{nameOf(p.model)}</span>
                  <span className="pl-3 tabular-nums text-slate-900">{money(p.units)}</span>
                </span>
              ))}
              <span className="text-slate-600">
                {shown.requests} {w("次请求", "requests")}
              </span>
            </div>
          ) : null}
        </div>
        <div aria-hidden className="col-start-2 mt-1.5 flex justify-between text-[11px] tabular-nums text-slate-500">
          {[0, 10, 20, days.length - 1].map((i) => (
            <span key={i}>{day(days[i].day, { month: "numeric", day: "numeric" })}</span>
          ))}
        </div>
      </div>
      {legend.length ? (
        <div role="group" aria-label={w("按模型筛选", "Filter by model")} className="flex min-w-0 flex-wrap gap-1">
          {legend.map((s) =>
            s.model ? (
              <button
                key={s.model}
                aria-pressed={model === s.model}
                onClick={() => choose(model === s.model ? "" : s.model)}
                className={
                  "inline-flex h-9 max-w-full items-center gap-1.5 rounded-lg px-2.5 text-xs outline-none transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring " +
                  (model === s.model
                    ? "bg-sky-100 font-semibold text-sky-800"
                    : "font-medium text-slate-700 hover:bg-slate-100")
                }
              >
                <span aria-hidden className="size-2 shrink-0 rounded-sm" style={{ background: s.color }} />
                <span className="truncate">{nameOf(s.model)}</span>
              </button>
            ) : (
              <span key="" className={"inline-flex h-9 items-center gap-1.5 px-2.5 " + muted}>
                <span aria-hidden className="size-2 shrink-0 rounded-sm" style={{ background: s.color }} />
                {nameOf("")}
              </span>
            ),
          )}
        </div>
      ) : null}
    </figure>
  );
}
