"use client";

import * as React from "react";
import Link from "next/link";
import { Button } from "@heroui/react";
import { ChevronDown, ShieldAlert } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AccountSectionError } from "@/components/dashboard/account-section";
import { WalletBadge } from "@/components/market/wallet-primitives";
import { messages, type MessageKey } from "@/lib/i18n";
import {
  getMarketProviderFinance, getMarketProviderHolds, getMarketProviderIncomeDays,
  type MarketEarningHold, type MarketProviderFinance, type MarketProviderIncomeDay,
} from "@/lib/market-wallet-api";
import { formatWalletUnits, roundWalletUnits } from "@/lib/market-wallet-money";
import { useAuth } from "@/components/auth/auth-provider";
import { subscribeMarketBalanceChanged } from "@/lib/market-balance-events";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { incomeText, mergeIncomeDays } from "@/lib/earning-settlement";

function holdReasonKey(kind: string): MessageKey {
  const key = `marketProviderFinance.holdReason.${kind}`;
  return (key in messages.en ? key : "marketProviderFinance.holdReason.other") as MessageKey;
}

function money2(raw: string) { return roundWalletUnits(raw, 2); }

export function ProviderFinancePanel() {
  const { session, loading: authLoading } = useAuth();
  const { locale, t } = useLocaleText();
  const [finance, setFinance] = React.useState<MarketProviderFinance | null>(null);
  const [holds, setHolds] = React.useState<MarketEarningHold[]>([]);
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
    setFinance(null); setHolds([]); setDays([]); setExhausted(false);
    setLoadedActor(undefined); setBusy(false); setError("");
    const refresh = async () => {
      if (!actor || !active || document.visibilityState !== "visible" || inFlight.current) return;
      const seq = ++generation.current;
      inFlight.current = true;
      try {
        const [nextFinance, firstDays, nextHolds] = await Promise.all([
          getMarketProviderFinance(), getMarketProviderIncomeDays(), getMarketProviderHolds(),
        ]);
        if (!active || seq !== generation.current) return;
        setFinance(nextFinance); setHolds(nextHolds);
        setDays(previous => mergeIncomeDays(previous, firstDays));
        if (firstDays.length < 30) setExhausted(true);
        setLoadedActor(actor); setError("");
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

  const income = incomeText(locale, t);
  const exact = (value: string) => formatWalletUnits(value, "$", locale);
  const money = (value: string) => <span className="tabular-nums" title={exact(value)}>{money2(value)}</span>;
  const linkClass = "inline-flex h-9 items-center rounded-lg px-2 text-sm font-medium text-primary hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

  return <section id="income" className="grid min-w-0 scroll-mt-6 gap-4 rounded-xl border border-border bg-card p-4 sm:p-6" aria-label={t("marketProviderFinance.title")}>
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
      <div className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
        <p>{t("marketProviderFinance.noEarnings")}</p>
        {finance.showStartSelling && <Link href={shareMarketHref({ workspace: "selling" })} className={linkClass}>{t("marketProviderFinance.startSelling")}</Link>}
      </div>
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
      <p className="text-sm leading-6 text-slate-600" title={finance.next ? exact(finance.next.amountUnits) : undefined}>
        {income.next(finance.next)}
      </p>
      {holds.length ? <aside className="grid gap-3 rounded-lg bg-amber-50 p-4 text-amber-950" aria-label={t("marketProviderFinance.holdsTitle")}>
        <h3 className="flex items-center gap-2 text-sm font-semibold text-amber-950"><ShieldAlert className="size-4" aria-hidden="true" />{t("marketProviderFinance.holdsTitle")}</h3>
        <p className="text-xs text-amber-900">{t("marketProviderFinance.holdsHelp")}</p>
        <ul className="grid gap-2">{holds.map(hold => <li key={`${hold.reasonKind}:${hold.reasonRef}`} className="flex flex-wrap items-center justify-between gap-2 text-sm">
          <span>{t(holdReasonKey(hold.reasonKind))} · {t("marketProviderFinance.holdLots", { count: hold.lots })}</span>
          <span className="tabular-nums">{exact(hold.heldUnits)}</span>
        </li>)}</ul>
      </aside> : null}
      <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="provider-income-days-title">
        <h4 id="provider-income-days-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("marketProviderFinance.daysTitle")}</h4>
        <div className="grid min-w-0 gap-2">
          {days.map(day => {
            const row = income.day(day);
            return <details key={day.day} className="group min-w-0 rounded-lg border border-slate-300">
              <summary className="grid min-w-0 cursor-pointer list-none grid-cols-[minmax(0,1fr)_auto_auto_auto] items-center gap-x-2 gap-y-1 rounded-lg px-2 py-2.5 hover:bg-slate-50 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring sm:grid-cols-[auto_minmax(0,1fr)_auto_auto_auto] sm:gap-x-3 sm:px-3 [&::-webkit-details-marker]:hidden">
                <time dateTime={day.day} className="truncate text-xs font-medium sm:text-sm">{row.date}</time>
                <span className="col-span-full row-start-2 truncate text-xs text-slate-600 tabular-nums sm:col-span-1 sm:col-start-2 sm:row-start-1" title={row.parts}>{row.parts}</span>
                <span className="col-start-3 row-start-1 text-right text-sm font-semibold">{money(day.netUnits)}</span>
                <WalletBadge className="col-start-2 row-start-1 justify-self-end px-1.5 sm:col-start-4" tone={row.tone}>{row.text}</WalletBadge>
                <ChevronDown aria-hidden="true" className="size-4 text-slate-500 group-open:rotate-180" />
              </summary>
              <ul className="grid min-w-0 gap-3 border-t border-border bg-slate-50 p-3">
                {day.items.map(item => (
                  <li key={`${item.kind}:${item.market}:${item.sourceId}`} className="grid min-w-0 gap-1 text-sm">
                    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                      <span className="min-w-0 font-medium [overflow-wrap:anywhere]">{item.label || item.sourceId || t("marketProviderFinance.unknownSource")}</span>
                      <span className="text-xs text-slate-600">{income.source(item)}{item.count > 1 && ` × ${item.count}`}</span>
                      <WalletBadge className="ml-auto" tone={item.state === "restricted" ? "warning" : item.state === "credited" ? "success" : "neutral"}>
                        {t(`earningSettlement.${item.state}`)}
                      </WalletBadge>
                    </div>
                    <p className="text-xs leading-5 text-slate-600 tabular-nums [overflow-wrap:anywhere]" title={income.formula(item, exact)}>
                      {income.formula(item, money2)}
                    </p>
                  </li>
                ))}
              </ul>
            </details>;
          })}
        </div>
        {!exhausted && days.length ? <div><Button size="sm" variant="ghost" className="h-9" isDisabled={busy} onPress={() => void more()}>{t(busy ? "common.loading" : "marketWallet.more")}</Button></div> : null}
      </section>
    </>}
  </section>;
}
