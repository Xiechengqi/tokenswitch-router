"use client";
import { UsageLine } from "../usage-comparison";

import * as React from "react";
import { Button } from "@heroui/react";
import { InfoHint } from "@/components/common/info-hint";
import { cn, compactTokens } from "@/lib/utils";
import { toolNames } from "../token/setup";
import { modelName } from "../token/model-groups";
import { choice, chosen, other, sub, useClock, useDaily, useWords } from "./common";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { money, type Subscription } from "./model";
import { askedFor, dollars, largestRequest, modelRows, reportedText, switchedText, usageNotes, type DayUsage } from "./usage";

/** Mounted only while open. Each subscription refresh also refreshes the selected day. */
export function Usage({ subscription, day }: { subscription: Subscription; day: number }) {
  const w = useWords();
  const { t } = useLocaleText();
  const clock = useClock();
  const [sort, setSort] = React.useState<"latest" | "expensive">("latest");
  const [attempt, retry] = React.useReducer((n: number) => n + 1, 0);
  const version = React.useMemo(() => [subscription, attempt], [subscription, attempt]);
  const { data, error, loading } = useDaily<DayUsage>(`me/subscriptions/${subscription.id}/usage?day=${day}`, version);
  const detail = data && !data.expired ? data : null;
  const largest = detail && detail.requests.latest.length > 1 && largestRequest(detail.requests.expensive[0], detail.usedPicos, clock.time, w);
  const tokens = (n: number) => compactTokens(n, w("zh-CN", "en"));
  return (
    <div aria-busy={loading} className={cn(sub, "grid min-w-0 content-start gap-2 tabular-nums")}>
      {error && (
        <div role="alert" className="flex items-center gap-2 text-rose-800">
          {w("用量明细加载失败", "Couldn’t load usage.")}
          <Button size="sm" variant="outline" className="h-9" onPress={retry}>{w("重试", "Retry")}</Button>
        </div>
      )}
      {!data && loading && <p role="status" className="h-80 rounded-lg bg-slate-50 p-3">{w("正在加载用量…", "Loading usage…")}</p>}
      {data?.overflowUnits && data.overflowUnits !== "0" && (
        <a href="/token-market/?view=usage" className="flex min-h-9 flex-wrap items-center justify-between gap-2 rounded-md bg-sky-50 px-2 text-sky-900 underline-offset-2 hover:underline focus-visible:outline-offset-[-2px]">
          <span>{t("shareMarket.overflow.usage")}</span>
          <strong>{money(data.overflowUnits)}</strong>
        </a>
      )}
      {detail && detail.requests.latest.length > 0 && (
        <>
          <ul className="grid min-w-0 gap-1.5">
            {modelRows(detail.models, w).map((m, i) => (
              <li key={i} className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2">
                <span className="min-w-0">
                  <span title={m.model} className="block truncate font-medium text-slate-900">{modelName(m.model)}</span>
                  <span aria-hidden className="block h-1 overflow-hidden rounded-full bg-slate-100">
                    <span className="block h-full rounded-full bg-accent" style={{ width: `${Math.min(100, 100 * Number(m.amount) / (Number(detail.usedPicos) || 1))}%` }} />
                  </span>
                  {switchedText(m, w) ? <span className="mt-0.5 block text-[11px] leading-4 text-slate-600 [overflow-wrap:anywhere]">{switchedText(m, w)}</span> : null}
                </span>
                <span className="font-semibold text-slate-900">{dollars(m.amount)}</span>
                <span className="min-w-12 text-right">{w(`${m.requests} 次`, `${m.requests} ${m.requests === 1 ? "call" : "calls"}`)}</span>
              </li>
            ))}
          </ul>
          {!!detail.keys?.length && <section className="grid min-w-0 gap-1 border-t border-slate-200 pt-2">
            <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("shareMarket.usage.byKey")}</h3>
            {detail.keys.map(k => <div key={k.id ?? "unattributed"} className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2">
              <span className="min-w-0 [overflow-wrap:anywhere]">{!k.id ? t("shareMarket.usage.unattributed") : k.name === "default" ? t("account.apiKeys.admin") : k.name}</span>
              <strong>{dollars(k.amount)}</strong>
              <span className="min-w-12 text-right">{t(k.requests === 1 ? "account.apiKeys.call" : "account.apiKeys.calls", { count: k.requests })}</span>
            </div>)}
          </section>}
          {largest && <p className="rounded-md bg-slate-50 px-2.5 py-2 text-slate-800 [overflow-wrap:anywhere]">{largest}</p>}
          <div role="group" aria-label={w("请求排序", "Request order")} className="mt-1 flex gap-1">
            {(["latest", "expensive"] as const).map((key) => (
              <button type="button" key={key} aria-pressed={sort === key} className={cn(choice, sort === key ? chosen : other)} onClick={() => setSort(key)}>
                {key === "latest" ? w("最近", "Latest") : w("最贵", "Most expensive")}
              </button>
            ))}
          </div>
          <ul key={day + sort} tabIndex={0} aria-label={w("请求记录", "Requests")} className="max-h-72 min-w-0 divide-y divide-slate-200 overflow-y-auto rounded-md border border-slate-300 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            {detail.requests[sort].map((r, i) => {
              const ok = r.status >= 200 && r.status < 300;
              const reported = reportedText(r, w);
              return (
                <li key={i} className="grid min-w-0 gap-0.5 px-2.5 py-2">
                  <div className="flex items-baseline gap-2 text-slate-900">
                    <span>{clock.time(r.atMs)}</span>
                    <span className="min-w-0 flex-1 truncate font-medium" title={r.model}>{r.model ? modelName(r.model) : w("被拒绝，没有用到模型", "Refused before reaching a model")}</span>
                    <b className="font-semibold">{dollars(r.amount)}</b>
                  </div>
                  <div className="flex flex-wrap items-center gap-x-2">
                    <span>{w("输入", "In")} {tokens(r.input)}</span>
                    <span>{w("缓存", "Cached")} {tokens(r.cached)}</span>
                    <span>{w("输出", "Out")} {tokens(r.output)}</span>
                    {r.requested ? <span className="[overflow-wrap:anywhere]">{w(`请求的是 ${askedFor(r.requested)}`, `Asked for ${askedFor(r.requested)}`)}</span> : null}
                    {r.tool && <span>{toolNames[r.tool]}</span>}
                    <span className={cn("ml-auto", ok ? "text-emerald-800" : "text-rose-800")}>
                      {ok ? w("成功", "OK") : w("失败", "Failed")} {r.status}
                    </span>
                  </div>
                  {reported && <p className="min-w-0 text-xs leading-5 text-amber-800 [overflow-wrap:anywhere]">
                    {reported} <InfoHint>{t("shareMarket.change.reportNote")}</InfoHint>
                  </p>}
                  <UsageLine estimate={r.routerEstimate} input={r.input + r.cached} output={r.output} />
                </li>
              );
            })}
          </ul>
        </>
      )}
      {data && usageNotes(data, subscription.whole, w).map((note) => <p key={note}>{note}</p>)}
    </div>
  );
}
