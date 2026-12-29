"use client";

import { cn } from "@/lib/utils";
import { sub, useClock, useWords } from "./common";
import { limitWarning, windowName, type LimitContext } from "./messages";
import type { Offered, Window } from "./model";

export function LimitLine({ source, context }: {
  source: Pick<Offered, "officialLimits" | "outageResetMs">;
  context?: LimitContext;
}) {
  const w = useWords();
  const clock = useClock();
  const text = limitWarning(source.officialLimits, w, clock, context, source.outageResetMs);
  return text ? <span className="block min-w-0 break-words text-xs leading-5 text-amber-800">{text}</span> : null;
}

export function LimitWindows({ windows }: { windows?: Window[] }) {
  const w = useWords();
  const clock = useClock();
  if (!windows?.length) return null;
  return (
    <div className="grid gap-2">
      {windows.map((window) => {
        const part = Math.min(100, window.usedMilli / 10);
        const name = windowName(window.name, w);
        const title = w(`官方${name}限额`, `Official ${name} limit`);
        return (
          <div key={window.name} className="grid gap-1">
            <p className={cn(sub, "tabular-nums")}>
              {w(`${title}：已用 ${part}%`, `${title} · ${part}% used`)}
              {window.resetsAtMs ? w(`，${clock.at(window.resetsAtMs)} 重置`, `, resets at ${clock.at(window.resetsAtMs)}`) : null}
            </p>
            <div role="progressbar" aria-label={w(`${title}已用`, `${title} used`)} aria-valuemin={0} aria-valuemax={100} aria-valuenow={part} className="h-1.5 overflow-hidden rounded-full bg-slate-200">
              <span className={cn("block h-full rounded-full", part >= 90 ? "bg-amber-500" : "bg-accent")} style={{ width: `${part}%` }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}
