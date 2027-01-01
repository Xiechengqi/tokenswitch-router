"use client";
import { LimitLine } from "./limits";
import { MaintenanceLine } from "@/components/market/maintenance";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ArrowUpRight, ChevronDown, KeyRound } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ProviderContactButton } from "@/components/common/provider-contacts";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClaimFields, ClaimPolicy, ClaimRecord, ClaimStatus, type Problem } from "../claims";
import { Dialog, Empty, heading, useData, type Catalog } from "@/components/market/token/common";
import { modelName } from "@/components/market/token/model-groups";
import { DASHBOARD_ACCOUNT_WALLET_PATH, WALLET_UPCOMING_ID } from "@/lib/dashboard-nav";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { canContactSeller } from "@/lib/seller-contact";
import { cn } from "@/lib/utils";
import { needsAttention, subscriptionQuota } from "./gateway";
import { useGatewaySuggestions } from "./gateway-queue";
import { ShareKeyEditor } from "@/components/dashboard/api-token-card";
import { ConnectDialog } from "./connect-dialog";
import { Usage } from "./day-usage";
import { firstUse } from "./connection";
import { OverflowSettings } from "./overflow";
import { Adjust } from "./adjust";
import { Switch } from "./switch";
import { SpeedLine } from "./speed";
import { card, daily, DailyBuyer, Facts, Notice, sub, Tag, useClock, useDaily, useNow, useTask, useWords, Who } from "./common";
import { buyerCause, changeText, continuationMessage, endReason, nextPeriod, renewalPause, renewalSummary, startWaitNotice, subscriptionOutage } from "./messages";
import { adjustPrefill, canExpand, cardFit, continuationReason, cost, coversOutage, DAY, dayFee, downFirst, downOn, duration, enableContinuation, fitKey, HOUR, money, outageContinuation, overflowHalt, planName, searchStatus, subscriptionDetailPath, suggestedDailyUsd, unsoldModels, used, type Detail, type Item, type Policy, type RenewalSummary, type Subscription } from "./model";
import { warnsAboutSwitchedExtra, type DayUsage } from "./usage";
import { Limits, priceOf, selfUse, violationText } from "./whole";

export function Subscriptions({
  summary,
  loading,
  error,
  focus,
  changed,
  offers,
  shop,
  buy,
  open,
  autoAdjust,
  adjustHandled,
}: {
  summary?: RenewalSummary | null;
  loading: boolean;
  error?: string;
  focus?: string;
  changed: () => void;
  offers: Item[];
  shop: () => void;
  buy: (offerId: string) => void;
  open: (id: string) => void;
  autoAdjust?: string | null;
  adjustHandled?: () => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const clock = useClock();
  const { items, policy } = React.useContext(DailyBuyer);
  const now = useNow();
  const forecast = renewalSummary(summary, w, clock.day);
  const [ended, showEnded] = React.useState(false);
  const running = downFirst((items ?? []).filter((s) => s.status !== "ended" && !(s.status === "closing" && s.kind === "trial")));
  const { suggestions, alternatives, dialog } = useGatewaySuggestions(running, now, policy?.trialUsdMicros);
  const urgent = running.filter(s => needsAttention(s, now));
  const cards: React.ReactNode[] = [...urgent, ...running.filter(s => !urgent.includes(s))].map(s =>
    s.kind === "trial" ? <TrialCard key={s.id} s={s} changed={changed} policy={policy} buy={() => buy(s.offerId)} />
      : <Card key={s.id} s={s} single={running.length === 1} focused={s.id === focus} changed={changed} offers={offers} policy={policy} open={open}
          alternative={alternatives.get(s.id)} autoAdjust={s.id === focus ? autoAdjust : undefined} adjustHandled={adjustHandled} />);
  cards.splice(urgent.length, 0, ...suggestions);
  const past = (items ?? []).filter((s) => !running.includes(s));
  React.useEffect(() => {
    if (focus && past.some((s) => s.id === focus)) showEnded(true);
    // Only when the page was opened for one subscription.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus, items]);
  return (
    <div className="grid min-w-0 gap-4">
      {error ? <Alert status="danger">{error}</Alert> : null}
      {!items && loading ? (
        <p role="status" className="py-10 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p>
      ) : items && !running.length ? (
        <Empty>
          <p>{w("还没有订阅。", "No subscriptions yet.")}</p>
          <Button variant="outline" size="sm" className="mt-3 h-9" onPress={shop}>{w("去选购", "Go to the shop")}</Button>
        </Empty>
      ) : null}
      {forecast ? (
        <div role="status" className={cn("flex min-w-0 flex-wrap items-center justify-between gap-2 text-sm tabular-nums",
          forecast.href ? "rounded-lg border border-amber-300 bg-amber-50 px-4 py-2 text-amber-950" : "text-slate-700")}>
          {summary && summary.totalUnits !== "0" ? (
            <a href={`${DASHBOARD_ACCOUNT_WALLET_PATH}#${WALLET_UPCOMING_ID}`} className="min-w-0 rounded leading-6 underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
              {forecast.text}
              {summary.clientUnits && summary.clientUnits !== "0" && <> · {t("marketWallet.upcoming.client", { amount: money(summary.clientUnits) })}</>}
              <ArrowUpRight className="ml-1 inline size-3.5" aria-hidden />
            </a>
          ) : <span className="min-w-0 leading-6">{forecast.text}</span>}
          {forecast.href ? <a className="button button--primary h-9 shrink-0 text-sm" href={forecast.href}>{forecast.action}</a> : null}
        </div>
      ) : null}
      {cards}
      {dialog}
      {past.length ? (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-past">
          <div className="flex items-center gap-2">
            <h3 id="daily-past" className={heading}>{w("已结束", "Ended")}<span className="ml-1.5 tabular-nums text-slate-400">{past.length}</span></h3>
            <Button size="sm" variant="ghost" className="h-9" aria-expanded={ended} onPress={() => showEnded(!ended)}>{ended ? w("收起", "Hide") : w("展开", "Show")}</Button>
          </div>
          {ended ? (
            <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
              {past.map((s) => (
                <li key={s.id} className={cn("flex min-w-0 flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-4 py-3 last:border-b-0", s.id === focus && "bg-sky-50")}>
                  <Who offered={s} tag={s.kind === "trial" ? <Tag tone="idle">{w("试用", "Trial")}</Tag> : null}>
                    {s.shareName} · {endReason(s.endReason, w)}
                    <SpeedLine speed={s.speed} personal ownLimits={s.ownLimits} />
                  </Who>
                  <span className={cn(sub, "tabular-nums")}>
                    {clock.day(s.createdMs)}
                    {BigInt(s.refundedUnits) > 0n ? w(` · 共退 ${money(s.refundedUnits)}`, ` · ${money(s.refundedUnits)} refunded`) : null}
                  </span>
                  {s.latestClaim && <ClaimLine claim={s.latestClaim} changed={changed} />}
                  <ProviderContactButton seller={s.seller} />
                </li>
              ))}
            </ul>
          ) : null}
        </section>
      ) : null}
    </div>
  );
}

/** A pointer shown with the low-quota warning only when switching is costly. */
function SwitchedExtraNote({ s, now }: { s: Subscription; now: number }) {
  const w = useWords();
  const { data } = useDaily<DayUsage>(`me/subscriptions/${s.id}/usage?day=${Math.floor(now / DAY)}`, 0, 60_000);
  if (!data || data.expired || !warnsAboutSwitchedExtra(data)) return null;
  return (
    <span className="mt-1 block">
      {w("部分请求被换成更贵的模型回答。点“看花在哪了”能看到多用了多少。", "Some requests were answered by a more expensive model. “See where it went” shows how much extra they cost.")}
    </span>
  );
}

function CardHeader({ s, changed, tag, expanded = true, children }: {
  s: Subscription; changed: () => void; tag: React.ReactNode; expanded?: boolean; children: React.ReactNode;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const clock = useClock();
  const [giving, give] = React.useState(false);
  const [open, setOpen] = React.useState(false);
  const [called, setCalled] = React.useState(false);
  const connect = s.shareName && s.status === "active";
  const colleague = connect && expanded && <Button variant="outline" size="sm" className="h-9" onPress={() => give(true)}>{t("account.apiKeys.colleague")}</Button>;
  const searchEnds = s.allowWebSearch && s.renewal?.allowWebSearch === false && !s.renewal.declined && s.nextDailyUsd !== 0;
  return (
    <>
      <header className={cn("flex min-w-0 flex-wrap items-center justify-between gap-3", !expanded && "gap-y-1")}>
        <Who offered={s} tag={tag}>
          {s.shareName}
          {expanded && <SpeedLine speed={s.speed} personal ownLimits={s.ownLimits} />}
        </Who>
        <div className={cn("flex min-w-0 flex-wrap gap-2", s.kind === "paid" && "max-sm:gap-1 max-sm:*:gap-1 max-sm:*:px-2 max-sm:*:text-xs")}>
          {s.kind === "trial" && colleague}
          {connect && (
            <Button size="sm" variant="outline" className="h-9" onPress={() => setOpen(true)}>
              <KeyRound aria-hidden className="size-4" />{w("连接", "Connect")}
            </Button>
          )}
          {children}
          {s.kind === "paid" && colleague}
        </div>
      </header>
      {(expanded || searchEnds) && (
        <p className={sub}>
          {expanded && searchStatus(s, w)}
          {searchEnds && <span className="text-amber-800">{expanded && w("。", ". ")}{w("续订后不含联网搜索。", "Web search ends at renewal.")}</span>}
        </p>
      )}
      <MaintenanceLine plan={s.maintenance} />
      {continuationReason(s) === "account" ? null : s.outage && s.outageReason === "quota" ? (
        !subscriptionOutage(s, w, clock.at) && <span className="text-xs leading-5 text-amber-800">{buyerCause("quota", w, s.outageResetMs, clock.at)}</span>
      ) : <LimitLine source={s} />}
      {connect && !called && firstUse(s) && (
        <Notice compact
          title={s.kind === "trial"
            ? w("还没有调用过。试用到时间就停止。", "No calls yet. The trial stops when its time is up.")
            : w("还没有调用过。额度每天重置，没用完不结转。", "No calls yet. Quota resets daily and unused quota does not roll over.")}
          action={<Button size="sm" variant="primary" className="h-9" onPress={() => setOpen(true)}>{w("接入工具", "Connect a tool")}</Button>}
        />
      )}
      {connect && giving && <ShareKeyEditor fixed={s.shareId} shares={new Map([[s.shareId,s.shareName || s.shareId]])} close={() => give(false)} />}
      {connect && open && <ConnectDialog s={s} close={() => setOpen(false)} changed={() => { setCalled(true); changed(); }} />}
    </>
  );
}

function TrialCard({ s, policy, buy, changed }: { s: Subscription; policy?: Policy; buy: () => void; changed: () => void }) {
  const w = useWords();
  const now = useNow();
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const total = (policy?.trialUsdMicros ?? 1_000_000) / 1_000_000;
  const spent = used(s.usedTodayPicos);
  return (
    <article className={card}>
      <CardHeader s={s} changed={changed}
        tag={<Tag tone={s.status === "pending" ? "idle" : "ok"}>{s.status === "pending" ? w("正在开通", "Starting") : w("试用中", "Trial")}</Tag>}>
        <Button size="sm" variant="primary" className="h-9" isDisabled={rentalsPaused} onPress={buy}>{w("正式购买", "Buy it")}</Button>
        <ProviderContactButton seller={s.seller} />
      </CardHeader>
      <div className="mt-4 grid max-w-xl gap-2">
        <Meter spent={spent} quota={total} caption={w("试用额度", "trial quota")} />
        <p className={sub}>
          {s.trialEndsMs
            ? w(`还剩 ${duration(s.trialEndsMs - now, w)}，到时间自动停止，不扣款。`, `${duration(s.trialEndsMs - now, w)} left. It stops by itself; nothing is charged.`)
            : w("等待卖家的 Client 确认，一般几秒钟。", "Waiting for the seller's Client, usually seconds.")}
        </p>
      </div>
    </article>
  );
}

function Meter({ spent, quota, caption, continuing, remaining }: {
  spent: number; quota: number; caption: string; continuing?: boolean; remaining?: string;
}) {
  const w = useWords();
  const part = quota ? Math.min(100, (spent / quota) * 100) : 0;
  return (
    <>
      <p className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3 tabular-nums">
        <span className="flex flex-wrap items-baseline gap-x-1.5 text-sm text-slate-600">
          <b className={cn("font-semibold text-slate-900", remaining ? "text-xl" : "text-3xl")}>${spent.toFixed(2)}</b>
          <span>/ ${quota} {caption}</span>
        </span>
        {remaining && <span className={sub}>{remaining}</span>}
      </p>
      <div role="progressbar" aria-label={w("已用", "Used")} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(part)} className="h-2.5 overflow-hidden rounded-full bg-slate-200">
        <span className={cn("block h-full rounded-full transition-[width] duration-500 motion-reduce:transition-none", continuing ? "bg-sky-600" : part >= 100 ? "bg-rose-500" : part >= 80 ? "bg-amber-500" : "bg-accent")} style={{ width: `${part}%` }} />
      </div>
    </>
  );
}

type DaySelection = { day?: number; open: boolean; scroll?: boolean };

function Card({ s, single, focused, changed, offers, policy, open, alternative, autoAdjust, adjustHandled }: {
  s: Subscription; single: boolean; focused: boolean; changed: () => void; offers: Item[]; policy?: Policy;
  open: (id: string) => void; alternative?: React.ReactNode; autoAdjust?: string | null; adjustHandled?: () => void;
}) {
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  const { session } = useAuth();
  const panel = React.useId();
  const [choice, setExpanded] = React.useState<boolean>();
  const expanded = choice ?? (single || focused);
  const showPeriod = expanded && !!s.periodStartMs;
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const { data: detail } = useDaily<Detail>(subscriptionDetailPath(s, expanded), version + s.revision, 60_000);
  const { t, locale } = useLocaleText();
  const changes = s.exit?.changes ?? [];
  const changedService = changes.length > 0;
  const [settings, setSettings] = React.useState(false);
  const [adjusting, setAdjusting] = React.useState<{ suggested?: number } | null>(null);
  const [leaving, leave] = React.useState(false);
  const [cancelStart, setCancelStart] = React.useState(false);
  const [switching, swap] = React.useState(false);
  const [cancelling, cancel] = React.useState(false);
  const task = useTask();
  const openAdjust = (suggested?: number) => setAdjusting({ suggested });
  const closeAdjust = () => setAdjusting(null);
  const place = React.useRef<HTMLElement>(null);
  React.useEffect(() => {
    if (!focused) return;
    setExpanded(undefined);
    if (autoAdjust !== "usage" || !s.periodStartMs) place.current?.scrollIntoView({ block: "start" });
    // Clearing a handled adjust parameter must not scroll back from usage.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focused]);
  const refresh = () => {
    bump();
    changed();
    if (session?.user?.id) notifyMarketBalanceChanged(session.user.id);
  };
  const act = (path: string, body: unknown) =>
    task.run(async () => {
      await daily(`me/subscriptions/${s.id}/${path}`, "POST", body);
      leave(false);
      refresh();
    });
  const keep = (dailyUsd: number) =>
    task.run(async () => {
      await daily(`me/subscriptions/${s.id}/next`, "PUT", { dailyUsd, revision: s.revision });
      cancel(false);
      refresh();
    });
  const active = s.status === "active";
  const interrupted = s.outage && !!s.outageReason;
  const downMs = s.outageSinceMs == null ? s.exit?.continuousMs : now - s.outageSinceMs;
  const overflow = active && !s.whole ? s.overflow : null;
  const quota = subscriptionQuota(s, now);
  const outage = quota !== "exhausted" && subscriptionOutage(s, w, clock.at);
  const paid = quota === "exhausted" && !!overflow?.limitUsd;
  const market = useData<Catalog>(overflow?.limitUsd && (quota !== "normal" || coversOutage(s)) ? "models" : null, 0, 60_000);
  const unsold = unsoldModels(s.models, market.data?.models);
  const halt = overflowHalt(overflow, s.models, unsold);
  const fallback = outageContinuation(s, halt);
  const showSettingOnly = interrupted && (overflow?.accountUnavailable || !continuationReason(s));
  const notice = fallback && fallback !== "prompt" && quota !== "exhausted" ? continuationMessage(s, fallback, t, w, clock.at) : null;
  const continuing = (paid && !halt) || fallback === "running";
  const spent = money(overflow?.spentUnits ?? 0);
  const limit = overflow?.limitUsd ?? 0;
  const enableOutage = () => {
    if (!overflow?.limitUsd) return setSettings(true);
    void task.run(async () => {
      await daily(`me/subscriptions/${s.id}/overflow`, "PUT", { limitUsd: limit, revision: overflow.revision, ...enableContinuation(s) });
      refresh();
    });
  };
  const today = Math.floor(now / DAY);
  const [selection, select] = React.useState<DaySelection>();
  React.useEffect(() => select(undefined), [quota, today, s.periodStartMs]);
  React.useEffect(() => { if (!expanded) select(undefined); }, [expanded]);
  const showUsage = React.useCallback(() => {
    setExpanded(true);
    select({ day: today, open: true, scroll: true });
  }, [today]);
  const selected = selection ?? (quota === "normal" ? { open: false } : { day: today, open: true });
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const expandable = canExpand(s) && !s.pending;
  const key = fitKey(s);
  const [visibleKey, showFit] = React.useState<string | null>(key);
  React.useLayoutEffect(() => {
    try { showFit(localStorage.getItem(key) ? null : key); } catch { showFit(key); }
  }, [key]);
  const dismissFit = () => {
    showFit(null);
    try { localStorage.setItem(key, "1"); } catch { /* Keep it hidden on this page. */ }
  };
  const fit = visibleKey === key && cardFit(s, quota);
  React.useEffect(() => {
    if (!autoAdjust) return;
    if (autoAdjust === "usage") showUsage();
    if (autoAdjust === "overflow" && overflow) setSettings(true);
    const prefill = adjustPrefill(s, quota, autoAdjust);
    if (prefill !== undefined && (!rentalsPaused || prefill <= s.currentDailyUsd)) openAdjust(prefill);
    adjustHandled?.();
  }, [adjustHandled, autoAdjust, overflow, quota, rentalsPaused, s, showUsage]);
  const next = s.nextDailyUsd;
  const renewal = s.renewal;
  const pause = renewalPause(s, w, clock.at);
  const period = nextPeriod(s, w, t, clock.day);
  const { dearer } = period;
  const shortfall = period.shortfall && <span className="font-semibold text-amber-800">{period.shortfall}</span>;
  const summary = !expanded && [
    s.periodStartMs && period.summary,
    shortfall,
    BigInt(s.refundedUnits ?? 0) > 0n && w(`本期已退 ${money(s.refundedUnits)}`, `${money(s.refundedUnits)} refunded this period`),
    s.exit && s.exit.weekMs > 0 && w(`近 7 天中断 ${duration(s.exit.weekMs, w)}`, `Down ${duration(s.exit.weekMs, w)} in the last 7 days`),
  ].filter(Boolean);
  const claims = (detail?.claims ?? (s.latestClaim ? [s.latestClaim] : []))
    .filter((c, i) => !c.resolvedMs || (expanded && i === 0))
    .map(c => <ClaimLine key={c.id} claim={c} changed={refresh} />);
  const usedToday = used(s.usedTodayPicos);
  const left = Math.max(0, s.currentDailyUsd - usedToday).toFixed(2);
  const reset = duration(s.resetsAtMs - now, w);
  const remaining = w(`还剩 $${left}，${reset}后重置`, `$${left} left, resets in ${reset}`);
  const prompt = !showSettingOnly && fallback === "prompt" && (
    <div className="flex flex-wrap items-center gap-2 text-xs text-amber-900">
      {t(overflow?.outage ? "shareMarket.overflow.accountPrompt" : overflow?.account ? "shareMarket.overflow.outagePrompt" : "shareMarket.overflow.bothPrompt")}
      <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={enableOutage}>{t("shareMarket.overflow.open")}</Button>
    </div>
  );
  const end = s.periodEndMs ?? 0;
  const sellerRow: [string, React.ReactNode][] = canContactSeller(s.seller)
    ? [[w("卖家", "Seller"), <ProviderContactButton key="seller" seller={s.seller} />]]
    : [];
  const waiting = startWaitNotice(s, now, w, clock.at);
  const state = waiting ?? (s.pending?.scheduled && s.pending.firstDay > today
    ? { tone: "sky" as const, text: w(`${clock.at(s.pending.firstDay * DAY)} 开始`, `Starts ${clock.at(s.pending.firstDay * DAY)}`) }
    : s.status === "pending"
      ? { tone: "idle" as const, text: w("正在开通", "Starting") }
      : s.status === "renewing"
        ? { tone: "warn" as const, text: w("已暂停", "Paused") }
        : s.status === "closing"
          ? { tone: "idle" as const, text: w("正在结束", "Ending") }
          : s.outage && quota !== "exhausted"
            ? { tone: "danger" as const, text: downMs ? w(`已中断 ${duration(downMs, w)}`, `Down for ${duration(downMs, w)}`) : w("中断中", "Down") }
            : changedService ? { tone: "warn" as const, text: t("shareMarket.change.tag") }
            : paid
              ? continuing
                ? { tone: "sky" as const, text: t("shareMarket.overflow.running") }
                : { tone: "danger" as const, text: t(`shareMarket.overflow.halt.${halt ?? "limit"}`) }
            : quota === "exhausted"
              ? { tone: "danger" as const, text: w("今日额度已用完", "Daily quota used up") }
              : quota === "low"
                ? { tone: "warn" as const, text: w("今日额度快用完", "Daily quota low") }
                : { tone: "ok" as const, text: w("正常", "Working") });
  // What leaving gives back: the days that have not begun. Today is settled
  // on top, for the part that could not be used.
  const daysLeft = Math.max(0, Math.round((end - (today + 1) * DAY) / DAY));
  return (
    <article ref={place} className={cn(card, "scroll-mt-24", !expanded && "p-3 sm:py-3", focused && "ring-2 ring-sky-200")}>
      <CardHeader s={s} changed={refresh} expanded={expanded}
        tag={<>{!notice && <Tag tone={state.tone}>{state.text}</Tag>}{s.whole ? <Tag tone="sky">{w("整租", "Whole Share")}</Tag> : null}</>}>
        {s.whole && (active || s.status === "renewing") ? (
          s.nextDailyUsd === 0 ? (
            <Button size="sm" variant="primary" className="h-9" isDisabled={!!s.pending || task.busy} onPress={() => void keep(s.currentDailyUsd)}>{w("恢复续订", "Renew after all")}</Button>
          ) : (
            <Button size="sm" variant="outline" className="h-9" isDisabled={!!s.pending || task.busy} onPress={() => cancel(true)}>{w("到期取消", "Cancel at the end")}</Button>
          )
        ) : active || s.status === "renewing" ? (
          <Button size="sm" variant="primary" className="h-9" isDisabled={!!s.pending} onPress={() => openAdjust()}>{w("调整额度", "Change quota")}</Button>
        ) : null}
        <Button size="sm" variant="ghost" className="h-9 outline-offset-[-2px]!" aria-expanded={expanded} aria-controls={panel}
          onPress={() => setExpanded(!expanded)}>
          {expanded ? w("收起", "Collapse") : w("详情", "Details")}
          <ChevronDown aria-hidden className={cn("size-4", expanded && "rotate-180")} />
        </Button>
      </CardHeader>
      {expanded && claims}

      {notice ? (
        <Notice compact tone={continuing ? "sky" : "danger"}
          title={notice.title}
          action={fallback === "off" ? (
            <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={enableOutage}>{t("shareMarket.overflow.continue")}</Button>
          ) : fallback === "balance" ? (
            <a className="button button--outline h-9 text-sm" href={DASHBOARD_ACCOUNT_WALLET_PATH}>{t("shareMarket.overflow.topUp")}</a>
          ) : null}
        >{notice.detail}{alternative}</Notice>
      ) : outage ? (
        <Notice tone="danger" title={outage.title} action={
          <a className="button button--outline h-9 text-sm" href="/token-market/">{outage.action}</a>
        }>
          {outage.detail}{alternative}
        </Notice>
      ) : null}
      {quota !== "normal" ? (
        <Notice
          tone={continuing ? "sky" : quota === "exhausted" ? "danger" : "warn"}
          title={paid ? t(halt ? `shareMarket.overflow.stopped.${halt}` : "shareMarket.overflow.spending", { spent, limit })
            : quota === "exhausted" ? w("今日额度已用完，新请求会被拒绝", "Today's quota is used up; new requests are refused") : w("今日额度已用 80% 以上", "Over 80% of today's quota is used")}
          action={
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              {overflow && !limit && (
                <Button size="sm" variant="outline" className="h-9" onPress={() => setSettings(true)}>{t("shareMarket.overflow.enable")}</Button>
              )}
              {halt === "balance" && <a className="button button--outline h-9 text-sm" href={DASHBOARD_ACCOUNT_WALLET_PATH}>{t("shareMarket.overflow.topUp")}</a>}
              {s.pending ? null : expandable ? (
                <Button size="sm" variant="primary" className="h-9" isDisabled={rentalsPaused} onPress={() => openAdjust(suggestedDailyUsd(s))}>{w("加额度，马上生效", "Add quota, starts now")}</Button>
              ) : limit ? null : (
                <a className="button button--outline h-9 text-sm" href="/token-market/">{w("去 Token 市场按量用", "Use the Token Market pay-as-you-go")}</a>
              )}
              <Button size="sm" variant="ghost" className="h-9" onPress={showUsage}>
                {w("看花在哪了", "See where it went")}
              </Button>
            </div>
          }
        >
          {limit ? <>
            {halt && halt !== "limit" ? t(`shareMarket.overflow.why.${halt}`, { models: unsold.map(modelName).join(", ") }) + " " : null}
            {paid || !halt ? t(paid ? "shareMarket.overflow.reset" : "shareMarket.overflow.ready", { limit }) : null}
          </>
            : quota === "exhausted"
            ? w(`${reset}后恢复。`, `It resumes in ${reset}.`)
            : w("用完后新请求会被拒绝，到重置后恢复。", "When it is gone, new requests are refused until the reset.")}
          {alternative}
          <SwitchedExtraNote s={s} now={now} />
        </Notice>
      ) : null}
      {active && s.exit?.allowed ? (
        <Notice
          title={changedService ? changeText(changes, t, locale) : s.exit.reason === "private_use" ? w("卖家私用了你租的账号，你可以提前退出", "The seller used the account you rent: you can leave early")
            : w(
            `${s.exit.continuousMs >= s.exit.requiredMs ? `已连续 ${duration(s.exit.continuousMs, w)}` : `最近 7 天有 ${duration(s.exit.weekMs, w)}`}用不了，你可以提前退出`,
            `${duration(Math.max(s.exit.continuousMs, s.exit.weekMs), w)} of downtime: you can leave early`,
          )}
          action={
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="outline" className="h-9" onPress={() => leave(true)}>{w("退出并退款", "Leave and get a refund")}</Button>
              {policy?.salesEnabled ? <Button size="sm" variant="primary" className="h-9" isDisabled={rentalsPaused} onPress={() => swap(true)}>{w("换一个", "Switch")}</Button> : null}
            </div>
          }
        >
          {changedService ? t(policy?.salesEnabled ? "shareMarket.change.options" : "shareMarket.change.leave") : !s.exit.reason || s.exit.reason === "outage"
            ? w("用不了的那些天已经按规则退款。也可以继续用，照常不变。", "Those days are refunded already. You can also stay; nothing changes.")
            : w("剩余的整天全额退款。也可以继续用，照常不变。", "All full days left are refunded. You can also stay; nothing changes.")}
          {!notice && !outage && s.outage && quota !== "exhausted" && alternative}
        </Notice>
      ) : null}
      {active && next > 0 && renewal?.needsConfirmation && !renewal.declined ? (
        <Notice
          title={renewal.termChanged ? t("shareMarket.term.forced", { days: s.nextPeriodDays, amount: money(renewal.amountUnits) }) : changedService && !dearer ? t("shareMarket.change.renew", { amount: money(renewal.amountUnits) }) : w(
            `下期涨价，${money(cost(next, s.lockedRateMilli ?? renewal.rateMilli, s.nextPeriodDays))} 变为 ${money(renewal.amountUnits)}`,
            `The next period costs ${money(renewal.amountUnits)} instead of ${money(cost(next, s.lockedRateMilli ?? renewal.rateMilli, s.nextPeriodDays))}`,
          )}
          action={<Button size="sm" variant="primary" className="h-9" isDisabled={task.busy} onPress={() => void act("confirm-renewal", { rateMilli: renewal.rateMilli, days: s.nextPeriodDays, revision: s.revision, changes })}>{t("shareMarket.change.accept")}</Button>}
        >
          {changedService ? t(dearer ? "shareMarket.change.both" : "shareMarket.change.newService") + (locale === "zh-CN" ? "" : " ") : null}
          {t("shareMarket.change.expiry", { time: clock.at(end) })}
        </Notice>
      ) : null}
      {pause ? (
        <Notice title={pause.title} action={pause.href ? <a className="button button--primary h-9 text-sm" href={pause.href}>{w("去充值", "Top up")}</a> : null}>
          {pause.detail}
        </Notice>
      ) : null}
      {s.pending && !s.pending.scheduled && s.status !== "renewing" ? (
        <p role="status" className={cn(sub, "mt-4 rounded-lg bg-slate-50 px-4 py-3")}>
          {s.pending.expand
            ? w(`正在增加 $${s.pending.dailyUsd}/天，等待卖家的 Client 确认。${money(s.pending.amountUnits)} 已冻结，确认后才扣款。`, `Adding $${s.pending.dailyUsd} a day. ${money(s.pending.amountUnits)} is reserved until the seller's Client confirms.`)
            : w(`等待卖家的 Client 确认。${money(s.pending.amountUnits)} 已冻结，确认后才扣款。`, `Waiting for the seller's Client. ${money(s.pending.amountUnits)} is reserved until it confirms.`)}
        </p>
      ) : null}
      {waiting ? (
        <Notice title={waiting.title} action={
          <Button size="sm" variant="primary" className="h-9" isDisabled={task.busy} onPress={() => setCancelStart(true)}>{waiting.action}</Button>
        }>
          {waiting.detail}
        </Notice>
      ) : s.pending?.scheduled ? (
        <p className={cn(sub, "mt-4 rounded-lg bg-slate-50 px-4 py-3")}>
          {s.whole ? w(`整租 30 天。${money(s.pending.amountUnits)} 已冻结，开始时才扣款。`, `The whole Share for 30 days. ${money(s.pending.amountUnits)} is reserved and charged when it starts.`) : t("shareMarket.term.scheduled", { daily: s.pending.dailyUsd, days: s.periodDays, amount: money(s.pending.amountUnits) })}
        </p>
      ) : null}

      {!expanded && prompt}
      {task.error ? <Alert status="danger" className="mt-4">{task.error}</Alert> : null}
      <div id={panel} className={cn("grid min-w-0", showPeriod
        ? "mt-5 gap-x-10 gap-y-6 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.35fr)]" : s.periodStartMs && "mt-2")}>
        <div className={cn("grid min-w-0 content-start", expanded ? "gap-2" : "gap-1")}>
          {s.periodStartMs && s.whole ? (
            <>
              <p className="flex flex-wrap items-baseline gap-x-1.5 tabular-nums">
                <b className={cn("font-semibold text-slate-900", expanded ? "text-3xl" : "text-xl")}>${usedToday.toFixed(2)}</b>
                <span className="text-sm text-slate-600">{w("今天用量，不限额", "used today, no quota")}</span>
              </p>
              {s.account && <Limits rental={s.account} now={now} />}
            </>
          ) : s.periodStartMs && active ? (
            <>
              <Meter continuing={continuing} spent={usedToday} quota={s.currentDailyUsd} remaining={expanded ? undefined : remaining}
                caption={interrupted ? w("今日已用", "used today") : w("今日额度", "today")} />
              {expanded && !interrupted && <p className={cn(sub, "tabular-nums")}>{remaining}</p>}
            </>
          ) : null}
          {showPeriod && overflow && (
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
              <span className={sub}>{showSettingOnly ? w("按量设置", "Pay-as-you-go settings") : t("shareMarket.overflow.title")}</span>
              <Button size="sm" variant="outline" className="h-9" onPress={() => setSettings(true)}>
                {!limit ? t("shareMarket.overflow.stop") : showSettingOnly ? w(`每天最多 $${limit}`, `Up to $${limit}/day`) : t("shareMarket.overflow.summary", { limit })}
              </Button>
            </div>
          )}
          {expanded && prompt}
          {summary && summary.length > 0 && (
            <p className={cn(sub, "wrap-anywhere tabular-nums")}>
              {summary.map((part, i) => <React.Fragment key={i}>{i > 0 && " · "}{part}</React.Fragment>)}
            </p>
          )}
          {!expanded && claims}
          {showPeriod ? (
            <div className="mt-2">
              <Facts
                rows={[
                  ...(s.whole && s.account
                    ? ([
                        [w("卖家今日自查", "Seller's checks today"), selfUse(s.account, w)],
                        ...(s.account.violations.length ? [[w("卖家私用记录", "Private use on record"), s.account.violations.map((v) => `${clock.day(v.day * DAY)} ${violationText(v.source, w)}`).join(w("、", ", "))]] : []),
                      ] as [React.ReactNode, React.ReactNode][])
                    : []),
                  [w("同时请求", "At once"), s.parallelLimit === null ? w("不限", "No limit") : s.minParallel != null
                    ? t("shareMarket.queue.atOnce", { max: s.parallelLimit, min: s.minParallel })
                    : w(`最多 ${s.parallelLimit} 个`, `Up to ${s.parallelLimit}`)],
                  [w("本期到", "Period ends"), clock.at(end)],
                  ...sellerRow,
                  ...(s.exit ? [[w("近 7 天中断", "Downtime, 7 days"), s.exit.weekMs ? duration(s.exit.weekMs, w) : w("没有", "None")] as [React.ReactNode, React.ReactNode]] : []),
                  [
                    w("下期", "Next period"),
                    <span className="block min-w-0 wrap-anywhere tabular-nums">
                      {period.text}
                      {period.hint && <span className={cn("block", sub)}>{period.hint}</span>}
                      {shortfall}
                    </span>,
                  ],
                ]}
              />
              {s.queueToday && (
                <p className={cn(sub, "mt-2 wrap-anywhere tabular-nums")}>
                  {[
                    s.queueToday.queued ? t("shareMarket.queue.waited", { queued: s.queueToday.queued, seconds: Math.round(s.queueToday.longestMs / 1000) }) : "",
                    s.queueToday.missed ? t("shareMarket.queue.missed", { missed: s.queueToday.missed }) : "",
                  ].filter(Boolean).join(locale === "zh-CN" ? "" : " ")}
                </p>
              )}
            </div>
          ) : expanded && sellerRow.length ? <div className="mt-3 max-w-xl"><Facts rows={sellerRow} /></div> : null}
          {fit && (
            <div className="mt-2 flex min-w-0 flex-wrap items-center gap-2 rounded-lg bg-slate-50 p-2 text-sm text-slate-700">
              <p className="min-w-0 grow basis-56 wrap-anywhere leading-5 tabular-nums">
                {fit.unused ? t("shareMarket.fit.unused", { days: fit.days }) : <>
                  {t("shareMarket.fit.peak", { days: fit.days, peak: used(fit.peakPicos).toFixed(2) })}{w("", " ")}
                  {t("shareMarket.fit.saving", { daily: fit.dailyUsd, saving: money(fit.savingUnits) })}
                </>}
              </p>
              <div className="flex flex-wrap items-center gap-1">
                <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy}
                  onPress={() => fit.unused ? cancel(true) : openAdjust(fit.dailyUsd)}>
                  {fit.unused ? t("shareMarket.fit.stop") : t("shareMarket.fit.apply", { daily: fit.dailyUsd })}
                </Button>
                <Button size="sm" variant="ghost" className="h-9" onPress={dismissFit}>{t("shareMarket.fit.dismiss")}</Button>
              </div>
            </div>
          )}
        </div>
        {showPeriod && (detail?.periodStartMs
          ? <Calendar key={detail.periodStartMs} s={detail} subscription={s} selected={selected} select={select} now={now} changed={refresh} />
          : <div aria-hidden className="h-28 rounded-lg bg-slate-50" />)}
      </div>
      {settings && overflow && <OverflowSettings s={s} close={() => setSettings(false)} done={() => { setSettings(false); refresh(); }} />}
      {adjusting ? <Adjust sub={s} suggested={adjusting.suggested} close={closeAdjust} done={() => { closeAdjust(); refresh(); }} /> : null}
      {switching ? <Switch from={s} shop={offers} policy={policy} close={() => swap(false)} done={(id) => { swap(false); refresh(); open(id); }} /> : null}
      {waiting && <ConfirmAlertDialog
        open={cancelStart}
        busy={task.busy}
        title={waiting.confirm}
        description={waiting.description}
        confirmLabel={waiting.action}
        cancelLabel={w("继续等", "Keep waiting")}
        onOpenChange={setCancelStart}
        onConfirm={() => { setCancelStart(false); void act("cancel-start", {}); }}
      />}
      <ConfirmAlertDialog
        open={cancelling}
        busy={task.busy}
        title={w("到期后不再续订？", "Stop renewing?")}
        description={w(`${clock.at(end)} 到期后结束，不再扣 ${priceOf(renewal?.amountUnits ?? "0", w)}。在那之前照常使用，也可以随时恢复。`, `It ends ${clock.at(end)} and ${priceOf(renewal?.amountUnits ?? "0", w)} is not charged again. It works as usual until then and you can change your mind.`)}
        confirmLabel={w("到期取消", "Cancel at the end")}
        cancelLabel={w("继续续订", "Keep renewing")}
        onConfirm={() => void keep(0)}
        onOpenChange={cancel}
      />
      <ConfirmAlertDialog
        open={leaving}
        busy={task.busy}
        title={w("现在退出？", "Leave now?")}
        description={
          <>
            {w(
              `马上停止使用。剩余 ${daysLeft} 个整天全额退款，约 ${money(dayFee(s.currentDailyUsd, s.lockedRateMilli ?? 0) * BigInt(daysLeft))}；今天按用不了的部分退。退款直接进钱包。`,
              `It stops at once. The ${daysLeft} full days left are refunded, about ${money(dayFee(s.currentDailyUsd, s.lockedRateMilli ?? 0) * BigInt(daysLeft))}, plus today's unusable part. The money goes to your wallet.`,
            )}
            {task.error ? <span role="alert" className="mt-2 block text-rose-700">{task.error}</span> : null}
          </>
        }
        confirmLabel={w("退出并退款", "Leave")}
        cancelLabel={w("继续用", "Stay")}
        onConfirm={() => void act("exit", {})}
        onOpenChange={leave}
      />
    </article>
  );
}

/** This period: how full each was, when it was down, and what came back. */
function Calendar({ s, subscription, selected, select, now, changed }: {
  s: Detail; subscription: Subscription; selected: DaySelection; select: (selection: DaySelection) => void; now: number; changed: () => void;
}) {
  const w = useWords();
  const clock = useClock();
  const { t } = useLocaleText();
  const section = React.useRef<HTMLDivElement>(null);
  React.useEffect(() => {
    if (selected.scroll) section.current?.scrollIntoView({ block: "start" });
  }, [selected]);
  const first = Math.floor(s.periodStartMs! / DAY);
  const today = Math.floor(now / DAY);
  const settled = new Map(s.days.map((day) => [day.day, day]));
  const usage = new Map(s.usage.map((day) => [day.day, day]));
  // The summary refreshes more often than the calendar.
  const live = subscription.resetsAtMs === (today + 1) * DAY ? subscription.usedTodayPicos : null;
  // Without a quota the fullest day sets the scale.
  const peak = Math.max(s.capacity?.dailyUsd ?? 0, 1, used(live), ...s.usage.map((day) => used(day.usedPicos)));
  const days = Array.from({ length: s.periodDays }, (_, index) => {
    const day = first + index;
    const bill = settled.get(day);
    const record = usage.get(day);
    const picos = (day === today ? live : null) ?? record?.usedPicos;
    return { day, bill, future: day > today, used: used(picos), hasUsage: record?.hasRequests || BigInt(picos ?? 0) > 0n,
      quota: s.whole ? peak : bill?.quotaUsd || s.currentDailyUsd, down: bill ? bill.downSeconds * 1000 : downOn(s.outages, s.lots, day, now) };
  });
  const seen = days.filter((day) => !day.future);
  const shown = seen.find((day) => day.day === selected.day) ?? seen.findLast((day) => day.down > 60_000) ?? seen.at(-1);
  const [claiming, claim] = React.useState(false);
  if (!shown) return null;
  const own = used(usage.get(shown.day)?.selfPicos);
  const bill = shown.bill;
  const claimed = s.claims.find((c) => c.day === shown.day);
  const text = claimed
    ? <ClaimStatus claim={claimed} fallback={w("已退款", "Refunded")} />
      : shown.down < 60_000
        ? w("没有中断。", "No downtime.")
        : w(`中断 ${duration(shown.down, w)}，`, `Down for ${duration(shown.down, w)}; `) +
          (bill ? w(`已退 ${money(bill.refundUnits)}。`, `${money(bill.refundUnits)} refunded.`)
            : shown.day === today ? w("当天结束后结算退款。", "the refund is settled after the day.")
            : w("等 Client 报上用量就结算退款，最多等 3 天。", "the refund follows once the Client reports the usage, within 3 days."));
  return (
    <div className="grid min-w-0 content-start gap-2">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4">
        <h3 className="text-sm font-semibold text-slate-900">{t("shareMarket.term.current", { days: s.periodDays, day: Math.min(s.periodDays, today - first + 1) })}</h3>
        <span className={cn(sub, "tabular-nums")}>{w(`本期已退 ${money(s.refundedUnits)}`, `${money(s.refundedUnits)} refunded`)}</span>
      </div>
      <div role="group" aria-label={w("每日用量", "Usage by day")} className={cn("grid gap-1", s.periodDays === 7 ? "grid-cols-7" : "grid-cols-10 sm:grid-cols-[repeat(15,minmax(0,1fr))]")}>
        {days.map((day) =>
          day.future ? (
            <span key={day.day} aria-hidden className="h-9 rounded-md border border-slate-200 bg-white" />
          ) : (
            <button
              key={day.day}
              type="button"
              aria-pressed={shown.day === day.day}
              aria-label={`${clock.day(day.day * DAY)}: $${day.used.toFixed(2)}` + (s.whole ? "" : ` / $${day.quota}`) + (day.down >= 60_000 ? w(`，中断 ${duration(day.down, w)}`, `, down ${duration(day.down, w)}`) : "")}
              onClick={() => select({ day: day.day, open: selected.open })}
              className={cn(
                "relative h-9 overflow-hidden rounded-md bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                day.day === shown.day ? "ring-2 ring-inset ring-slate-700" : day.day === today ? "ring-2 ring-inset ring-accent" : "hover:bg-slate-200",
              )}
            >
              <span aria-hidden className={cn("absolute inset-x-0 bottom-0 -z-0", day.day === today ? "bg-accent" : "bg-[#93b4ff]")} style={{ height: `${Math.min(100, (day.used / day.quota) * 100)}%` }} />
              {day.down >= 60_000 ? <span aria-hidden className="absolute inset-x-0 top-0 h-1.5 bg-rose-600" /> : null}
              {day.day === shown.day ? <span aria-hidden className="absolute inset-0 rounded-md ring-2 ring-inset ring-slate-700" /> : null}
            </button>
          ),
        )}
      </div>
      <p aria-live="polite" className={cn(sub, "tabular-nums")}>
        <b className="font-semibold text-slate-900">{clock.day(shown.day * DAY)}</b>{" "}
        {s.whole
          ? w(`用了 $${shown.used.toFixed(2)}，卖家自查 $${own.toFixed(2)}。`, `$${shown.used.toFixed(2)} used. The seller’s checks used $${own.toFixed(2)}.`)
          : w(`用了 $${shown.used.toFixed(2)} / $${shown.quota}。`, `$${shown.used.toFixed(2)} of $${shown.quota} used.`)} {text}{" "}
        {bill?.claimable && !claimed && bill.claimableUntilMs > now ? (
          <Button size="sm" variant="ghost" className="h-9" onPress={() => claim(true)}>
            {w("这天有问题", "Something was wrong")}
          </Button>
        ) : null}
      </p>
      {(shown.hasUsage || selected.scroll) && (
        <div ref={section} className="grid min-w-0 scroll-mt-24 gap-2">
          <Button size="sm" variant="ghost" className="h-9 justify-self-start" aria-expanded={selected.open}
            onPress={() => select({ day: shown.day, open: !selected.open })}>
            {w("花在哪了", "Where it went")}<ChevronDown aria-hidden className={cn("size-4", selected.open && "rotate-180")} />
          </Button>
          {selected.open && <Usage subscription={subscription} day={shown.day} />}
        </div>
      )}
      <div aria-hidden className={cn(sub, "flex flex-wrap gap-x-4")}>
        {([["bg-[#93b4ff]", s.whole ? w("用量", "Used") : w("已用额度", "Used")], ["bg-rose-600", w("当天有中断", "Down that day")], ["border border-slate-300 bg-white", w("还没到", "To come")]] as const).map(([color, name]) => (
          <span key={name} className="inline-flex items-center gap-1.5"><i className={cn("size-2.5 rounded-sm", color)} />{name}</span>
        ))}
      </div>
      {claiming ? <Claim s={s} day={shown.day} close={() => claim(false)} done={() => { claim(false); changed(); }} /> : null}
    </div>
  );
}

function Claim({ s, day, close, done }: { s: Detail; day: number; close: () => void; done: () => void }) {
  const w = useWords();
  const clock = useClock();
  const task = useTask();
  const [problem, choose] = React.useState<Problem>("unavailable");
  const [reason, setReason] = React.useState("");
  return (
    <Dialog
      title={w(`${clock.day(day * DAY)} 有什么问题？`, `What was wrong on ${clock.day(day * DAY)}?`)}
      subtitle={`${planName(s, w)} · ${s.shareName ?? ""}`}
      close={close}
      footer={
        <>
          <Button variant="ghost" className="min-h-11 px-5" onPress={close}>{w("取消", "Cancel")}</Button>
          <Button variant="primary" className="min-h-11 px-5" isDisabled={task.busy || (problem === "other" && [...reason.trim()].length < 5)} onPress={() => void task.run(async () => { await daily(`me/subscriptions/${s.id}/claims`, "POST", { day, problem, reason: reason.trim() }); done(); })}>
            {w("提交申诉", "Send")}
          </Button>
        </>
      }
    >
      <ClaimFields problem={problem} choose={choose} reason={reason} edit={setReason} />
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}

function ClaimLine({ claim, changed }: { claim: Detail["claims"][number]; changed: () => void }) {
  const { t } = useLocaleText();
  const clock = useClock();
  const now = useNow();
  const [confirm, show] = React.useState(false);
  const task = useTask();
  const title = t("market.claim.day", { date: clock.day(claim.day * DAY) });
  const canWithdraw = !claim.resolvedMs && (claim.response === "manual" ||
    (claim.response === "waiting" && (claim.deadlineMs ?? 0) > now));
  return <div className="flex w-full min-w-0 flex-wrap items-start gap-2 text-xs text-slate-800">
    <details className="min-w-0 flex-1 basis-48 [overflow-wrap:anywhere]">
      <summary className="min-h-9 cursor-pointer py-2 font-medium leading-5 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        {title} · <ClaimStatus claim={claim} />
      </summary>
      <ClaimRecord claim={claim} />
    </details>
    {canWithdraw && <Button size="sm" variant="outline" className="h-9" onPress={() => show(true)}>{t("market.claim.withdraw")}</Button>}
    {canWithdraw && <div className="basis-full"><ClaimPolicy claim={claim} /></div>}
    {confirm && <ConfirmAlertDialog open title={title} description={t("market.claim.withdrawConfirm")}
      confirmLabel={t("market.claim.withdraw")} cancelLabel={t("market.claim.cancel")} busy={task.busy}
      extra={task.error && <Alert status="danger">{task.error}</Alert>} onOpenChange={show}
      onConfirm={() => void task.run(async () => {
        await daily("me/claims/" + claim.id, "POST", { action: "withdraw" });
        show(false);
        changed();
      })} />}
  </div>;
}
