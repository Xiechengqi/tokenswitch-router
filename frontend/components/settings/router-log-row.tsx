import { memo } from "react";
import { parseRouterLog } from "@/lib/router-log";
import { cn, formatDateTime } from "@/lib/utils";

export const RouterLogRow = memo(function RouterLogRow({ line, locale }: { line: string; locale: string }) {
  const { time, level, content } = parseRouterLog(line);
  return (
    <li className="grid min-w-0 grid-cols-[auto_1fr] items-baseline gap-x-3 gap-y-0.5 px-3 py-2 text-xs leading-5 sm:grid-cols-[13rem_3rem_minmax(0,1fr)]">
      {time && (
        <>
          <time dateTime={time} className="tabular-nums text-slate-600">{formatDateTime(time, locale)}</time>
          <span className={cn("font-semibold", level === "ERROR" ? "text-rose-700" : level === "WARN" ? "text-amber-700" : "text-slate-600")}>
            {level}
          </span>
        </>
      )}
      <span className={cn("col-span-full min-w-0 whitespace-pre-wrap font-mono text-slate-800 [overflow-wrap:anywhere]", time && "sm:col-span-1")}>
        {content}
      </span>
    </li>
  );
});
