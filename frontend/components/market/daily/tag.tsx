/* No HeroUI here: unit tests render these without a bundler. */
import * as React from "react";
import { cn } from "@/lib/utils";
import type { Words } from "./model";

export function Tag({ tone = "sky", children }: { tone?: "sky" | "ok" | "warn" | "danger" | "idle"; children: React.ReactNode }) {
  const tones = {
    sky: "bg-sky-100 text-sky-800",
    ok: "bg-emerald-50 text-emerald-800",
    warn: "bg-amber-100 text-amber-900",
    danger: "bg-rose-50 text-rose-800",
    idle: "bg-slate-100 text-slate-700",
  };
  return (
    <span className={cn("inline-flex shrink-0 items-center whitespace-nowrap rounded px-1.5 text-[11px] font-semibold leading-5 tabular-nums", tones[tone])}>
      {children}
    </span>
  );
}
export function InterruptionTag({ steady, w }: { steady: boolean; w: Words }) {
  return steady === false ? <Tag tone="warn">{w("常中断", "Often down")}</Tag> : null;
}
