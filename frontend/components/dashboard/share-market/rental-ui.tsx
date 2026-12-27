import * as React from "react";
import type { LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

export type RentalTone = "ok" | "info" | "warn" | "danger" | "idle";

const CHIP: Record<RentalTone, string> = {
  ok: "border-emerald-200 bg-emerald-50 text-emerald-800",
  info: "border-sky-200 bg-sky-50 text-sky-800",
  warn: "border-amber-300 bg-amber-50 text-amber-900",
  danger: "border-rose-200 bg-rose-50 text-rose-800",
  idle: "border-slate-300 bg-slate-50 text-slate-700",
};
const DOT: Record<RentalTone, string> = {
  ok: "bg-emerald-500", info: "bg-sky-500", warn: "bg-amber-500", danger: "bg-rose-500", idle: "bg-slate-400",
};
const FILL: Record<RentalTone, string> = {
  ok: "bg-emerald-500", info: "bg-sky-500", warn: "bg-amber-500", danger: "bg-rose-500", idle: "bg-slate-400",
};

export function StatusChip({ tone, children, className }: { tone: RentalTone; children: React.ReactNode; className?: string }) {
  return (
    <span role="status" className={cn("inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full border px-2 py-0.5 text-[11px] font-medium leading-4", CHIP[tone], className)}>
      <span aria-hidden className={cn("size-1.5 rounded-full", DOT[tone])} />
      {children}
    </span>
  );
}

export type MeterPart = { percent: number; tone: RentalTone; soft?: boolean };

/** What is left, as a filled bar that empties. Parts are drawn left to right. */
export function QuotaMeter({ label, percent, parts, size = "sm" }: {
  label: string;
  percent: number;
  parts: MeterPart[];
  size?: "sm" | "lg";
}) {
  return (
    <div role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(percent)}
      className={cn("flex w-full gap-px overflow-hidden rounded-full bg-slate-200", size === "lg" ? "h-3" : "h-1.5")}>
      {parts.filter(part => part.percent > 0).map((part, index) => (
        <span key={index} style={{ width: `${part.percent}%` }}
          className={cn("h-full min-w-1 transition-[width] duration-500 ease-out motion-reduce:transition-none", FILL[part.tone], part.soft && "opacity-40")} />
      ))}
    </div>
  );
}

export function MeterLegend({ tone, soft, label, value }: { tone: RentalTone; soft?: boolean; label: string; value: string }) {
  return (
    <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
      <span aria-hidden className={cn("size-2 rounded-full", FILL[tone], soft && "opacity-40")} />
      {label} <b className="font-semibold tabular-nums text-slate-900">{value}</b>
    </span>
  );
}

/** A number worth reading at a glance. Lay several out in `RentalStats`. */
export function RentalStat({ icon: Icon, label, value, exact, unit, hint, children }: {
  icon: LucideIcon;
  label: string;
  value: string;
  /** The unrounded value, on hover. */
  exact?: string;
  unit?: string;
  hint?: string;
  children?: React.ReactNode;
}) {
  return (
    <div className="grid min-w-0 content-start gap-1 rounded-xl border border-slate-300 bg-white px-3 py-2.5">
      <dt className="flex min-w-0 items-center gap-1.5 text-xs text-slate-600">
        <Icon aria-hidden className="size-3.5 shrink-0" /><span className="truncate">{label}</span>
      </dt>
      <dd className="min-w-0">
        <strong title={exact} className="text-base font-semibold tabular-nums text-slate-900 sm:text-lg">{value}</strong>
        {unit ? <span className="ml-1 text-xs text-slate-600">/ {unit}</span> : null}
        {hint ? <span className="block truncate text-[11px] leading-4 text-slate-600" title={hint}>{hint}</span> : null}
        {children}
      </dd>
    </div>
  );
}

export function RentalStats({ children }: { children: React.ReactNode }) {
  return <dl className="grid min-w-0 auto-cols-fr grid-flow-col gap-2 empty:hidden">{children}</dl>;
}

/** The current time, refreshed once a minute: as fast as a day/hour readout can change. */
export function useMinuteClock() {
  const [nowMs, setNowMs] = React.useState(() => Date.now());
  React.useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  return nowMs;
}
