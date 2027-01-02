"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { ShareFreeUserNotice } from "@/components/dashboard/share-free-users";
import { field, heading } from "@/components/market/token/common";
import { getDashboard, getShareFreeUserCount } from "@/lib/api";
import { cn } from "@/lib/utils";
import { card, daily, label, sub, useClock, useDaily, useNow, useTask, useWords } from "./common";
import { commonRate, dailyTerms, defaultSelection, MAX_BATCH, MAX_TOTAL, remainingSelection, totalError, type Progress } from "./list-many-model";
import { endingHint, explain, shareReason } from "./messages";
import { family, money, planName, STEP, type Candidate, type Item, type Offer, type Policy } from "./model";
import { peerRates, SearchField, TermsFields, useRate } from "./selling";
import { relistHint } from "./selling-model";
import { listingSummary, sharedTerms, spareText, startTerms } from "./spare";

export type ListManyProps = {
  shares: Candidate[]; offers: Offer[]; policy: Policy; shop: Item[]; bps?: number;
  notice: React.ReactNode; back: () => void; refresh: () => void; done: () => void;
};

async function accountPools(signal: AbortSignal) {
  const dashboard = await getDashboard(AbortSignal.any([signal, AbortSignal.timeout(15_000)]));
  return new Map(dashboard.shares?.map(share => [share.shareId, share.capacityPoolId]));
}

/** Only the next missing count has a request in flight. Changing the amounts
 * or completing a poll does not restart the queue. */
function useFreeUsers(ids: string[]) {
  const [counts, setCounts] = React.useState(new Map<string, number>());
  const next = ids.find(id => !counts.has(id));
  React.useEffect(() => {
    if (!next) return;
    const controller = new AbortController();
    void getShareFreeUserCount(next, controller.signal).then(count => {
      if (!controller.signal.aborted) setCounts(previous => new Map(previous).set(next, count));
    });
    return () => controller.abort();
  }, [next]);
  return counts;
}

export function ListMany({ shares, offers, policy, shop, bps, notice, back, refresh, done }: ListManyProps) {
  const w = useWords();
  const now = useNow();
  const { day } = useClock();
  const task = useTask();
  const accounts = useDaily(accountPools);
  const [terms, change] = React.useState(() => sharedTerms(policy));
  const [rows, setRows] = React.useState(() => shares.filter(share => !share.blockedReason).map(share => {
    const start = startTerms(share, policy, peerRates(shop, share));
    return { share, rate: start.rateMilli, value: String(Math.max(start.totalDailyUsd, terms.minDailyUsd)) };
  }));
  const blocked = shares.filter(share => share.blockedReason);
  const { checked, sharedWith } = defaultSelection(rows.map(row => row.share), accounts.data ?? new Map());
  const [selection, select] = React.useState<string[]>();
  const [progress, setProgress] = React.useState(new Map<string, Progress>());
  const selected = selection ?? checked;
  const available = rows.filter(({ share }) => progress.get(share.shareId) !== "listed");
  const picked = available.filter(({ share }) => selected.includes(share.shareId));
  const freeUsers = useFreeUsers(task.busy ? [] : selected);
  const rate = useRate(commonRate(picked.map(row => row.rate)));
  const first = picked[0]?.share;
  const samePlan = first && picked.every(({ share }) => family(share) === family(first) && planName(share, w) === planName(first, w));
  const search = picked.find(({ share }) => share.webSearch?.pricePicos)?.share.webSearch;
  const invalid = picked.some(row => totalError(Number(row.value), terms.minDailyUsd, w));
  const summary = invalid ? null : listingSummary(picked.map(row => Number(row.value)), rate.rate, bps);
  const count = picked.length;
  const retry = picked.some(({ share }) => typeof progress.get(share.shareId) === "object");
  const canSubmit = !accounts.loading && count > 0 && count <= MAX_BATCH && !invalid && rate.rate !== null;
  const mounted = React.useRef(true);
  React.useEffect(() => {
    mounted.current = true;
    document.getElementById("daily-create")?.focus();
    return () => { mounted.current = false; };
  }, []);
  React.useEffect(() => {
    if (!task.busy) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [task.busy]);

  const submit = () => task.run(async () => {
    if (!canSubmit || rate.rate === null) return;
    // A retry of just one plan must keep the price agreed for the whole batch.
    rate.setText(rate.text);
    const results = new Map(progress);
    const ids = picked.map(({ share }) => share.shareId);
    for (const id of ids) results.set(id, "waiting");
    for (const { share: { shareId, webSearch }, value } of picked) {
      results.set(shareId, "sending");
      setProgress(new Map(results));
      try {
        await daily("me/offers", "POST", { shareId, terms: dailyTerms(terms, Number(value), rate.rate, webSearch) });
        results.set(shareId, "listed");
      } catch (error) {
        results.set(shareId, { error });
      }
      if (!mounted.current) return;
    }
    const remaining = remainingSelection(ids, results);
    if (!remaining.length) return done();
    setProgress(results);
    select(remaining);
    refresh();
  });

  return (
    <fieldset disabled={task.busy} className="grid min-w-0 items-start gap-4 [overflow-wrap:anywhere] lg:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)]" aria-labelledby="daily-create">
      <section className={cn(card, "grid gap-3")}>
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <h2 id="daily-create" tabIndex={-1} className="text-base font-semibold text-slate-900 focus-visible:outline-offset-[-2px]">
            {w("一次挂多份", "List several at once")}
          </h2>
          <Button size="sm" variant="ghost" className="h-9" isDisabled={task.busy} onPress={back}>{w("只挂一份", "List just one")}</Button>
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3 className={heading}>{w("按每日额度分着卖", "By daily quota")}<span className="ml-1.5 tabular-nums text-slate-400">{rows.length}</span></h3>
          <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy || accounts.loading || count === Math.min(MAX_BATCH, available.length)}
            onPress={() => select(available.slice(0, MAX_BATCH).map(({ share }) => share.shareId))}>{w("全选", "Select all")}</Button>
          <Button size="sm" variant="ghost" className="h-9" isDisabled={task.busy || !count} onPress={() => select([])}>{w("全不选", "Clear all")}</Button>
          <span className={cn(sub, "ml-auto")}>{w("每天一共卖多少", "Sell per day in total")}</span>
        </div>
        {rows.length > MAX_BATCH && <p className={sub}>{w("一次最多 50 份", "Up to 50 Shares at a time")}</p>}
        {accounts.loading && <p role="status" className={sub}>{w("正在核对共用额度的账号…", "Checking which Shares use the same account…")}</p>}
        <div className="grid min-w-0 gap-2 sm:gap-0">
          {rows.map(({ share, value }, index) => {
            const { shareId: id, spare, currentIssue } = share;
            const name = share.shareName || id;
            const result = progress.get(id);
            const listed = result === "listed";
            const on = selected.includes(id) && !listed;
            const error = on && totalError(Number(value), terms.minDailyUsd, w);
            const other = sharedWith.get(id);
            const users = on && freeUsers.get(id);
            const notes = [
              other && w(`和 ${other} 是同一个账号，额度共用`, `Shares the same account and quota with ${other}`),
              !accounts.loading && accounts.data?.get(id) === undefined && w("无法核对账号，请确认额度后手动勾选", "Account unknown. Check the quota before selecting."),
              currentIssue && shareReason(currentIssue, w, undefined, share.creditsUsedUp, "seller"),
              share.clientListed && w("这台 Client 也在整台出租，有人买下后会暂停整租。", "This Client is also for rent. A purchase pauses whole-Client rentals."),
              endingHint(share.ending, now, w, day),
              share.fixedModel && !share.source?.custom && w(`固定模型 ${share.fixedModel}`, `Fixed model ${share.fixedModel}`),
              relistHint(offers, id, w),
              on && !error && spareText({ spare, capacity: share.capacity, total: Number(value), least: policy.minDailyUsd }, w).warning,
            ].filter(Boolean).join(" · ");
            return (
              <div key={id} className={cn("grid min-w-0 grid-cols-[minmax(0,1fr)_6.75rem] items-center gap-x-2 gap-y-1 rounded-lg border px-2.5 py-2 sm:rounded-none sm:border-x-0 sm:border-b-0",
                error ? "border-rose-500 bg-rose-50" : "border-slate-300")}>
                <label className="flex min-h-9 min-w-0 cursor-pointer items-center gap-2 text-sm">
                  <input type="checkbox" className="size-4 shrink-0 accent-sky-700" checked={on}
                    disabled={accounts.loading || listed || (!on && count >= MAX_BATCH)}
                    onChange={event => select(event.target.checked ? [...selected, id] : selected.filter(item => item !== id))} />
                  <span className="min-w-0">
                    <span className={label}>{planName(share, w)}{share.source?.name && ` · ${share.source.name}`}</span>
                    <span className="block text-xs leading-5 text-slate-700">{name}
                      <span className="tabular-nums text-slate-600"> · {spare
                        ? w(`每天约闲 $${spare.spareDailyUsd.toLocaleString("en-US")}`, `About $${spare.spareDailyUsd.toLocaleString("en-US")} unused per day`)
                        : w("闲置额度未知", "Unused quota unknown")}</span>
                    </span>
                  </span>
                </label>
                <label className="relative flex min-w-0 items-center">
                  <span aria-hidden className="absolute left-2 text-sm text-slate-600">$</span>
                  <input type="number" inputMode="numeric" step={STEP} min={terms.minDailyUsd} max={MAX_TOTAL}
                    className={cn(field, "w-full pl-5 pr-1 text-base tabular-nums disabled:bg-slate-50 disabled:text-slate-600", error && "border-rose-500")}
                    aria-label={w(`${name} 每天一共卖多少，美元`, `Daily total for ${name} in dollars`)}
                    aria-invalid={!!error} aria-describedby={error ? `daily-error-${index}` : undefined}
                    value={value} disabled={!on} onChange={event => {
                      const value = event.target.value;
                      setRows(rows.map(row => row.share === share ? { ...row, value } : row));
                    }} />
                </label>
                {error && <p id={`daily-error-${index}`} className="col-span-2 text-xs leading-5 text-rose-700">{error}</p>}
                {!listed && notes && <p className="col-span-2 text-xs leading-5 text-amber-800">{notes}</p>}
                {users ? <div className="col-span-2"><ShareFreeUserNotice action="list" count={users} /></div> : null}
                {result && (
                  <p role="status" className={cn("col-span-2 text-xs font-semibold leading-5", listed ? "text-emerald-700" : typeof result === "object" ? "text-rose-700" : "text-slate-700")}>
                    {result === "waiting" ? w("等待", "Waiting") : result === "sending" ? w("提交中…", "Submitting…")
                      : result === "listed" ? w("已挂出", "Listed") : w("失败 · ", "Failed · ") + explain(result.error, w)}
                  </p>
                )}
              </div>
            );
          })}
        </div>
        {!!blocked.length && (
          <details className={cn(sub, "border-t border-slate-200 pt-2")}>
            <summary className="cursor-pointer rounded py-2 font-medium focus-visible:outline-offset-[-2px]">
              {w(`另有 ${blocked.length} 份暂不能挂`, `${blocked.length} more unavailable to list`)}
            </summary>
            {blocked.map(share => <p key={share.shareId}>{share.shareName || share.shareId} · {shareReason(share.blockedReason, w)}</p>)}
          </details>
        )}
      </section>
      <section className={cn(card, "grid gap-4")} aria-labelledby="daily-shared-terms">
        <h3 id="daily-shared-terms" className={heading}>{w("共用条件", "Shared terms")}</h3>
        <TermsFields prefix="daily-many" terms={terms} change={change} rate={rate} policy={policy} peers={samePlan ? peerRates(shop, first) : null} />
        <SearchField support={search} whole={false} checked={!!search && (terms.allowWebSearch ?? true)}
          change={allowWebSearch => change({ ...terms, allowWebSearch })}
          hint={w("搜索费用从买家额度扣，不支持的会自动跳过。", "Searches use the buyer’s quota. Unsupported Shares are skipped automatically.")} />
        <dl className="grid gap-2 border-t border-slate-200 pt-4 text-sm tabular-nums text-slate-700" aria-live="polite">
          <div className="flex justify-between gap-3">
            <dt>{w(`已勾选 ${count} 份`, `${count} selected`)}</dt>
            <dd className={label}>{summary ? w(`每天一共 $${summary.total.toLocaleString("en-US")}`, `$${summary.total.toLocaleString("en-US")} per day`) : "—"}</dd>
          </div>
          <div className="flex justify-between gap-3">
            <dt>{w("全部卖出 30 天约", "All sold for 30 days, approx.")}</dt>
            <dd className={label}>{summary?.full == null ? "—" : money(summary.full)}</dd>
          </div>
          <div className="flex justify-between gap-3">
            <dt>{w("扣佣金后到手约", "After fees, approx.")}{bps !== undefined && ` (${bps / 100}%)`}</dt>
            <dd className={label}>{summary?.net == null ? "—" : money(summary.net)}</dd>
          </div>
        </dl>
        {notice}
        {invalid && <p role="alert" className="text-xs text-rose-700">{w("请修改标红的每日额度。", "Check the daily amounts shown in red.")}</p>}
        {task.error && <Alert status="danger">{task.error}</Alert>}
        <Button variant="primary" className="min-h-11 w-full" isDisabled={task.busy || !canSubmit} onPress={() => void submit()}>
          {task.busy ? <><Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" />{w("提交中…", "Submitting…")}</>
            : retry ? w(`重试 ${count} 份`, `Retry ${count}`) : w(`挂出 ${count} 份`, `List ${count} ${count === 1 ? "Share" : "Shares"}`)}
        </Button>
      </section>
    </fieldset>
  );
}
