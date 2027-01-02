"use client";

import * as React from "react";
import Link from "next/link";
import { Button } from "@heroui/react";
import { ChevronDown, ShieldAlert } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AccountSectionError } from "@/components/dashboard/account-section";
import { MarketServiceDisputesList } from "@/components/dashboard/market-buyer-disputes-list";
import { useNow } from "@/components/market/daily/common";
import { WalletBadge } from "@/components/market/wallet-primitives";
import {
  getMarketProviderFinance, getMarketProviderHolds, getMarketProviderIncomeDays,
  type MarketProviderHold, type MarketProviderFinance, type MarketProviderIncomeDay, type MarketServiceDispute,
} from "@/lib/market-wallet-api";
import { formatWalletUnits, roundWalletUnits } from "@/lib/market-wallet-money";
import { useAuth } from "@/components/auth/auth-provider";
import { subscribeMarketBalanceChanged } from "@/lib/market-balance-events";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { incomeText, mergeIncomeDays } from "@/lib/earning-settlement";

function money2(raw: string) { return roundWalletUnits(raw, 2); }

function IncomeHolds({ finance, now, disputes }: { finance: MarketProviderFinance; now: number; disputes: MarketServiceDispute[] }) {
  const { locale, t } = useLocaleText();
  // null = failed. `of` is the summary this list was read for.
  const [loaded, setLoaded] = React.useState<{ of: MarketProviderFinance; holds: MarketProviderHold[] | null }>();
  const [retry, setRetry] = React.useState(0);
  // Refresh with each successful summary poll. Retrying this list leaves the
  // summary, expanded days and pagination intact.
  React.useEffect(() => {
    let active = true;
    getMarketProviderHolds().then(
      holds => { if (active) setLoaded({ of: finance, holds }); },
      () => { if (active) setLoaded({ of: finance, holds: null }); },
    );
    return () => { active = false; };
  }, [finance, retry]);

  const holds = loaded?.holds;
  const total = BigInt(finance.summary.restrictedUnits);
  if (!holds?.length && total === 0n) return null;
  // A settlement can land between the two reads. Never show a mismatched list.
  const matched = holds?.reduce((sum, h) => sum + BigInt(h.heldUnits), 0n) === total;
  const rows = matched && holds ? incomeText(locale, t, now).holds(holds, now, disputes) : [];
  const action = rows.some(row => row.href);
  return <aside id="income-holds" tabIndex={-1} aria-labelledby="income-holds-title"
    className={`grid min-w-0 scroll-mt-24 gap-2 rounded-lg border p-3 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring sm:p-4 ${action ? "border-amber-300 bg-amber-50 text-amber-950" : "border-slate-300 bg-slate-50 text-slate-800"}`}>
    <h4 id="income-holds-title" className={`flex items-center gap-2 text-xs font-semibold uppercase tracking-wide ${action ? "text-amber-700" : "text-slate-500"}`}>
      <ShieldAlert className="size-4" aria-hidden="true" />{t("marketProviderFinance.holdsTitle")}
    </h4>
    <p className="text-xs leading-5">{t("marketProviderFinance.holdsHelp")}</p>
    {!rows.length && holds !== null && loaded?.of !== finance ? <p role="status" className="text-sm">{t("common.loading")}</p>
      : !rows.length ? <AccountSectionError message={t("marketProviderFinance.holdsFailed")} onRetry={() => { setLoaded(undefined); setRetry(n => n + 1); }}
        className="[&_button]:h-9 [&_button]:outline-offset-[-2px]" />
      : <ul className="grid min-w-0 divide-y divide-current/15">
        {rows.map(row => <li key={`${row.reasonKind}:${row.reasonRef}`}
          className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 py-2 text-sm last:pb-0">
          <div className="min-w-0 flex-1 basis-64 [overflow-wrap:anywhere]">
            <p className="font-medium">{row.title}</p>
            {row.detail && <p className="mt-0.5 text-xs leading-5">{row.detail}</p>}
          </div>
          <span className="font-semibold tabular-nums" title={formatWalletUnits(row.heldUnits, "$", locale)}>{money2(row.heldUnits)}</span>
          {row.href && <Link href={row.href} className="ml-auto inline-flex h-9 items-center rounded-lg border border-slate-300 bg-white px-3 text-xs font-medium text-slate-900 shadow-sm hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {row.action ?? t("marketProviderFinance.respond")}
          </Link>}
        </li>)}
      </ul>}
  </aside>;
}

export function ProviderFinancePanel() {
  const { session, loading: authLoading } = useAuth();
  const { locale, t } = useLocaleText();
  const now = useNow();
  const [finance, setFinance] = React.useState<MarketProviderFinance | null>(null);
  const [days, setDays] = React.useState<MarketProviderIncomeDay[]>([]);
  const [exhausted, setExhausted] = React.useState(false);
  const [loadedActor, setLoadedActor] = React.useState<string>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [retry, setRetry] = React.useState(0);
  const generation = React.useRef(0);
  const inFlight = React.useRef(false);
  const actor = session?.authenticated ? session.user?.id : undefined;

  React.useEffect(() => {
    let active = true;
    setFinance(null); setDays([]); setExhausted(false);
    setLoadedActor(undefined); setBusy(false); setError("");
    const refresh = async () => {
      if (!actor || !active || document.visibilityState !== "visible" || inFlight.current) return;
      const seq = ++generation.current;
      inFlight.current = true;
      try {
        const [nextFinance, firstDays] = await Promise.allSettled([
          getMarketProviderFinance(), getMarketProviderIncomeDays(),
        ]);
        if (!active || seq !== generation.current) return;
        if (nextFinance.status === "rejected") throw nextFinance.reason;
        setFinance(nextFinance.value);
        setLoadedActor(actor); setError("");
        if (firstDays.status === "rejected") throw firstDays.reason;
        setDays(previous => mergeIncomeDays(previous, firstDays.value));
        if (firstDays.value.length < 30) setExhausted(true);
      } catch (cause) {
        if (active && seq === generation.current) setError(cause instanceof Error ? cause.message : String(cause));
      } finally { if (active && seq === generation.current) inFlight.current = false; }
    };
    const onVisible = () => { void refresh(); };
    const off = actor ? subscribeMarketBalanceChanged(actor, onVisible) : () => {};
    const timer = window.setInterval(onVisible, 15_000);
    window.addEventListener("focus", onVisible);
    document.addEventListener("visibilitychange", onVisible);
    onVisible();
    return () => { active = false; generation.current++; inFlight.current = false; window.clearInterval(timer); off(); window.removeEventListener("focus", onVisible); document.removeEventListener("visibilitychange", onVisible); };
  }, [actor, retry]);

  const more = async () => {
    const before = days.at(-1)?.day;
    if (loadedActor !== actor || !before || busy || inFlight.current) return;
    const seq = ++generation.current;
    inFlight.current = true; setBusy(true);
    try {
      const page = await getMarketProviderIncomeDays(before);
      if (seq !== generation.current) return;
      setDays(previous => mergeIncomeDays(previous, page));
      if (page.length < 30) setExhausted(true);
      setError("");
    } catch (cause) { if (seq === generation.current) setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { if (seq === generation.current) { setBusy(false); inFlight.current = false; } }
  };

  const income = incomeText(locale, t, now);
  const schedule = income.schedule(finance?.next ?? null, finance?.upcoming);
  const exact = (value: string) => formatWalletUnits(value, "$", locale);
  const money = (value: string) => <span className="tabular-nums" title={exact(value)}>{money2(value)}</span>;
  const linkClass = "inline-flex h-9 items-center rounded-lg px-2 text-sm font-medium text-primary hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

  return <section id="income" className="grid min-w-0 gap-4 rounded-xl border border-border bg-card p-4 sm:p-6" aria-label={t("marketProviderFinance.title")}>
    <header className="flex min-w-0 flex-wrap items-center justify-between gap-2">
      <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("marketProviderFinance.title")}</h3>
      <Link href="/account/wallet/" className={linkClass}>{t("earningSettlement.wallet")}</Link>
    </header>
    {error ? <AccountSectionError message={error} onRetry={() => setRetry(value => value + 1)} /> : null}
    {!authLoading && !session?.authenticated ? (
      <p className="text-sm text-muted-foreground">{t("earningSettlement.signInRequired")}</p>
    ) : !finance || loadedActor !== actor ? (
      !error && <p role="status" className="text-sm text-muted-foreground">{t("common.loading")}</p>
    ) : !finance.hasFinanceActivity ? (
      <>
        <div className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          <p>{t("marketProviderFinance.noEarnings")}</p>
          {finance.showStartSelling && <Link href={shareMarketHref({ workspace: "selling" })} className={linkClass}>{t("marketProviderFinance.startSelling")}</Link>}
        </div>
        <MarketServiceDisputesList key={actor} side="seller" refresh={finance} />
      </>
    ) : <>
      <dl className="flex flex-wrap gap-x-6 gap-y-3 sm:gap-x-12">
        {(["pending", "credited", "restricted"] as const).map(key => {
          const value = finance.summary[`${key}Units`];
          if (key === "restricted" && BigInt(value) === 0n) return null;
          return <div key={key} className="min-w-0">
            <dt className="text-xs text-muted-foreground">{t(`earningSettlement.${key}`)}</dt>
            <dd className="mt-1 break-all text-lg font-semibold sm:text-xl">{money(value)}</dd>
          </div>;
        })}
      </dl>
      {schedule.rows.length > 0 && (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="provider-upcoming-title">
          <h4 id="provider-upcoming-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("earningSettlement.upcoming")}</h4>
          <dl className="grid min-w-0 grid-cols-1 gap-y-1 sm:flex sm:flex-wrap sm:gap-x-8 sm:gap-y-3">
            {schedule.rows.map(({ date, amountUnits }) => (
              <div key={date ?? "processing"} className="flex min-w-0 items-baseline justify-between gap-2 sm:block">
                <dt className="text-sm sm:text-xs sm:text-muted-foreground">{income.creditDate(date)}</dt>
                <dd className="min-w-0 text-right text-sm tabular-nums [overflow-wrap:anywhere] sm:mt-1 sm:text-left sm:font-medium">{money(amountUnits)}</dd>
              </div>
            ))}
          </dl>
        </section>
      )}
      <p className="text-sm leading-6 text-slate-600" title={schedule.amountUnits ? exact(schedule.amountUnits) : undefined}>
        {schedule.text}
      </p>
      <MarketServiceDisputesList key={actor} side="seller" refresh={finance}>
        {items => <IncomeHolds finance={finance} now={now} disputes={items} />}
      </MarketServiceDisputesList>
      <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="provider-income-days-title">
        <h4 id="provider-income-days-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("marketProviderFinance.daysTitle")}</h4>
        <div className="grid min-w-0 gap-2">
          {days.map(day => {
            const row = income.day(day);
            return <details key={day.day} className="group min-w-0 rounded-lg border border-slate-300">
              <summary className="grid min-w-0 cursor-pointer list-none grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-x-2 gap-y-1 rounded-lg px-2 py-2.5 hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring md:grid-cols-[auto_minmax(0,1fr)_auto_fit-content(45%)_auto] md:gap-x-3 md:px-3 [&::-webkit-details-marker]:hidden">
                <time dateTime={day.day} className="truncate text-xs font-medium sm:text-sm">{row.date}</time>
                <span className="col-span-full row-start-2 min-w-0 text-xs text-slate-600 tabular-nums [overflow-wrap:anywhere] md:col-span-1 md:col-start-2 md:row-start-1" title={row.parts}>{row.parts}</span>
                <span className="col-start-2 row-start-1 text-right text-sm font-semibold md:col-start-3">{money(day.netUnits)}</span>
                <WalletBadge className="col-span-full row-start-3 max-w-full min-w-0 justify-self-start whitespace-normal px-1.5 [overflow-wrap:anywhere] md:col-span-1 md:col-start-4 md:row-start-1" tone={row.tone}>{row.text}</WalletBadge>
                <ChevronDown aria-hidden="true" className="size-4 text-slate-500 group-open:rotate-180" />
              </summary>
              <ul className="grid min-w-0 gap-3 border-t border-border bg-slate-50 p-3">
                {day.items.map(item => {
                  const status = income.state(item);
                  const [title, detail] = income.headings(item);
                  return <li key={`${item.kind}:${item.market}:${item.sourceId}`} className="grid min-w-0 gap-1 text-sm">
                    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                      <span className="min-w-0 font-medium [overflow-wrap:anywhere]">{title}</span>
                      <span className="min-w-0 text-xs text-slate-600 [overflow-wrap:anywhere]">{detail}{item.count > 1 && ` × ${item.count}`}</span>
                      <WalletBadge className="ml-auto max-w-full min-w-0 whitespace-normal [overflow-wrap:anywhere]" tone={status.tone}>{status.text}</WalletBadge>
                      {BigInt(item.restrictedUnits) > 0n && <a href="#income-holds" className={linkClass}>{t("marketProviderFinance.viewReason")}</a>}
                    </div>
                    <p className="text-xs leading-5 text-slate-600 tabular-nums [overflow-wrap:anywhere]" title={income.formula(item, exact)}>
                      {income.formula(item, money2)}
                    </p>
                  </li>;
                })}
              </ul>
              {day.items.some(item => item.kind === "share_daily" && BigInt(item.refundedUnits) > 0n) && (
                <p className="px-3 py-2 text-xs leading-5 text-slate-600">{t("market.platformCoverHelp")}</p>
              )}
            </details>;
          })}
        </div>
        {!exhausted && days.length ? <div><Button size="sm" variant="ghost" className="h-9" isDisabled={busy} onPress={() => void more()}>{t(busy ? "common.loading" : "marketWallet.more")}</Button></div> : null}
      </section>
    </>}
  </section>;
}
