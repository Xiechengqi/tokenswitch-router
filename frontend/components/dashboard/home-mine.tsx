"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DailyBuyer, QuotaBar, Tag, useClock, useDaily, useNow, useWords, Who } from "@/components/market/daily/common";
import { firstUse } from "@/components/market/daily/connection";
import { subscriptionQuota } from "@/components/market/daily/gateway";
import { nextPeriod, renewalSummary } from "@/components/market/daily/messages";
import { duration, used, type Catalog, type Policy, type RenewalSummary, type Subscription } from "@/components/market/daily/model";
import { idleAccounts, type SpareSum } from "@/components/market/daily/spare";
import { canConnect, subscriptionLimit, subscriptionState, wholeUsage } from "@/components/market/daily/subscription-state";
import { getClientRentals } from "@/lib/client-rentals";
import { clientMarketTenantHref, shareDailyHref, shareMarketHref } from "@/lib/dashboard-nav";
import { useDashboardData } from "./dashboard-data";
import { useDashboardFocus } from "./dashboard-focus";
import { rememberMine } from "./home-mine-preview";
import { homeMineState, ownedShares, type HomeOffers } from "./home-mine-state";

const [ConnectDialog, preloadConnect] = lazyModule(async () => (await import("@/components/market/daily/connect-dialog")).ConnectDialog, { quiet: true });
const poll = { pollMs: 60_000, keepLastOnError: true };
const rentalCount = async (signal: AbortSignal) => (await getClientRentals("current", 1, undefined, signal)).total;
const focus = "rounded focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";
const link = focus + " hover:underline underline-offset-2";
const button = "h-9 shrink-0 rounded-lg px-2 text-xs outline-offset-[-2px]! focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const mine = shareDailyHref("mine");
const selling = shareDailyHref("selling");

export type MineInfo = { visible: boolean; ready: boolean; spare?: SpareSum };
type Subscriptions = { items: Subscription[]; renewalSummary: RenewalSummary | null };
type Connection = { s: Subscription; trigger: HTMLOrSVGElement; closed?: boolean };

function MineCard({ s, now, policy, connect, release }: {
  s: Subscription; now: number; policy?: Policy; connect: (next: Connection) => void; release?: () => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const clock = useClock();
  const { state, outage, continuing } = subscriptionState(s, now, subscriptionQuota(s, now), w, t, clock.at);
  const limit = subscriptionLimit(s, policy);
  const spent = used(s.usedTodayPicos);
  const unused = firstUse(s);
  const trial = s.kind === "trial";
  const period = !trial && nextPeriod(s, w, t, clock.day);
  const left = s.trialEndsMs && duration(s.trialEndsMs - now, w);
  const summary = period ? period.summary : left ? w(`试用还剩 ${left}`, `Trial ends in ${left}`) : "";
  return (
    <article className="flex min-w-0 flex-col justify-between gap-1 rounded-xl border border-slate-200 bg-white px-3 py-2 text-xs tabular-nums text-slate-600 shadow-sm">
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <a href={shareDailyHref("mine", s.id)} className={link + " min-w-0 flex-1 basis-28"}>
          <Who offered={s} inline />
        </a>
        {state.tone !== "ok" && (
          <span className="min-w-0 [&>span]:whitespace-normal" title={outage ? outage.title : undefined}>
            <Tag tone={state.tone}>{state.text}</Tag>
          </span>
        )}
      </div>
      <div className="flex min-w-0 items-center justify-between gap-2">
        <div className="grid min-w-0 flex-1 gap-1">
          <p className="[overflow-wrap:anywhere]">
            {limit !== null && (trial ? w("试用额度 ", "Trial quota ") : w("今天 ", "Today "))}
            <strong className="font-semibold text-slate-900">${spent.toFixed(2)}</strong>
            {limit === null ? " " + wholeUsage(w) : ` / $${limit}`}
          </p>
          {limit !== null && <QuotaBar spent={spent} quota={limit} continuing={continuing} thin />}
        </div>
        {canConnect(s) && (
          <Button size="sm" variant={unused ? "primary" : "outline"} className={button}
            {...preloadOnIntent(preloadConnect)} onClick={event => connect({ s, trigger: event.currentTarget })} onBlur={release}>
            {unused ? w("接入工具", "Connect a tool") : w("连接", "Connect")}
          </Button>
        )}
      </div>
      <p className="leading-4 [overflow-wrap:anywhere]">
        {unused && <span className="font-medium text-amber-800">{w("还没有调用过", "No calls yet")}{summary && " · "}</span>}
        {summary}
        {period && period.shortfall && <span className="font-medium text-amber-800"> {period.shortfall}</span>}
      </p>
    </article>
  );
}

function MineLinks({ state, idle }: { state: ReturnType<typeof homeMineState>; idle: ReturnType<typeof idleAccounts> }) {
  const w = useWords();
  const { seller, shares, moreShares, client } = state;
  const { setFocus, openDrawer } = useDashboardFocus();
  if (!seller && !shares.length && !client && !idle) return null;
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 rounded-xl border border-slate-200 bg-white px-3 py-2 text-sm text-slate-700 shadow-sm [overflow-wrap:anywhere]">
      {seller && <>
        <a className={link + " font-medium text-accent"} href={selling}>{seller.text}</a>
        {seller.issues.map(issue => (
          <a key={issue.id} className={link + " text-amber-800"} href={shareMarketHref({ workspace: "selling", shareId: issue.shareId })}>
            {issue.text}
          </a>
        ))}
        {seller.more && <a className={link + " text-amber-800"} href={selling}>{seller.more}</a>}
      </>}
      {shares.map(share => (
        <Button key={share.id} size="sm" variant="outline" className={button + " max-w-full text-amber-800"}
          onPress={() => {
            setFocus({ kind: "share", id: share.id, source: "client-board" });
            openDrawer("share", share.id);
          }}>
          <span className="min-w-0 truncate" title={share.name}>{share.name}</span>{share.status}
        </Button>
      ))}
      {moreShares && <span className="text-amber-800">{moreShares}</span>}
      {idle && <span>{idle.text} <a className={link + " whitespace-nowrap font-medium text-accent"} href={idle.href}>{w("去挂售", "List it")}</a></span>}
      {client && <a className={link + " font-medium text-accent"} href={clientMarketTenantHref()}>{client}</a>}
    </div>
  );
}

export function HomeMine({ publish }: { publish: (info: MineInfo) => void }) {
  const { session } = useAuth();
  const { data, loading } = useDashboardData();
  const w = useWords();
  const now = useNow();
  const clock = useClock();
  const [version, refresh] = React.useReducer(n => n + 1, 0);
  const [connection, connect] = React.useState<Connection>();
  const owned = ownedShares(data?.shares, session?.user?.email);
  const subscriptions = useDaily<Subscriptions>("me/subscriptions", version, poll);
  const offers = useDaily<HomeOffers>(owned.length ? "me/offers" : null, 0, poll);
  const rentals = useDaily(rentalCount, 0, poll);
  const spare = useDaily<SpareSum>("me/spare", 0, poll).data;
  const state = homeMineState({
    owned, subscriptions: subscriptions.data?.items, offers: offers.data, rentals: rentals.data, triggerId: connection?.s.id,
  }, now, w);
  const { visible, buyer } = state;
  const policy = useDaily<Catalog>(buyer.cards.some(s => s.kind === "trial") ? "catalog" : null, 0, poll).data?.policy;
  const pending = (!data && loading) || [subscriptions, offers, rentals].some(r => r.loading && r.data === undefined);
  React.useLayoutEffect(() => {
    if (visible || !pending) publish({ visible, ready: !pending, spare });
  }, [visible, pending, spare, publish]);
  const place = React.useRef<HTMLElement>(null);
  React.useEffect(() => {
    if (!pending) rememberMine(place.current?.offsetHeight ?? 0);
  });

  if (!visible) return null;
  const forecast = renewalSummary(subscriptions.data?.renewalSummary, w, clock.day);
  return (
    <section ref={place} aria-labelledby="home-mine-title" className="flex min-w-0 flex-col gap-2 self-start tabular-nums">
      <div className="flex min-h-6 items-center justify-between gap-2">
        <h2 id="home-mine-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">
          {buyer.count ? w("我的订阅", "My subscriptions") : w("我的", "Mine")}
          {buyer.count > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{buyer.count}</span>}
        </h2>
        {buyer.count > 0 && <a className={link + " text-sm font-medium text-accent"} href={mine}>{w("全部", "All")}</a>}
      </div>
      {forecast?.href && (
        <div role="status" className="flex min-w-0 items-center justify-between gap-2 rounded-lg border border-amber-300 bg-amber-50 px-2 py-1 text-xs leading-4 text-amber-950 sm:px-3 sm:text-sm">
          <span className="min-w-0 [overflow-wrap:anywhere]">{forecast.text}</span>
          <a className={"button button--primary " + button} href={forecast.href}>{forecast.action}</a>
        </div>
      )}
      {buyer.count > 0 && (
        <div className="grid min-w-0 grid-cols-1 gap-2 md:grid-cols-3">
          {buyer.cards.map(s => <MineCard key={s.id} s={s} now={now} policy={policy} connect={connect}
            release={connection?.closed && connection.s.id === s.id ? () => connect(undefined) : undefined} />)}
        </div>
      )}
      {buyer.more && <a className={link + " w-fit max-w-full text-xs text-accent"} href={mine}>{buyer.more}</a>}
      <MineLinks state={state} idle={idleAccounts(spare, w)} />
      {connection && !connection.closed && (
        <DailyBuyer.Provider value={{ items: subscriptions.data?.items, policy }}>
          <ConnectDialog s={connection.s} changed={refresh} close={() => {
            connect({ ...connection, closed: true });
            requestAnimationFrame(() => connection.trigger.focus({ preventScroll: true }));
          }} />
        </DailyBuyer.Provider>
      )}
    </section>
  );
}
