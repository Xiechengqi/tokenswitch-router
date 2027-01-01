"use client";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { readAuthState } from "@/lib/auth";
import { sameLoginContext } from "@/lib/password-auth";
import { Button } from "@heroui/react";
import { ArrowLeftRight, Check, History, Loader2, Plus, RefreshCw, Zap } from "lucide-react";
import { DetailDisclosure, DetailRow } from "@/components/common/detail-rows";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { preloadOnIntent } from "@/components/common/lazy-module";
import { InPlaceTopup, preloadTopup } from "@/components/market/lazy-in-place-topup";
import { ApiError, changeShareRental, shareRentalQuotas } from "@/lib/api";
import { trialHours } from "@/lib/client-checkout";
import type { MessageKey } from "@/lib/i18n";
import { formatUnitsCentsDown } from "@/lib/market-wallet-money";
import { formatQuotaPicos, formatUsdLimit } from "@/lib/share-value-quota";
import type { MarketWalletQuoteFunding, RentalQuota, RentalAddonOrder, ShareMarketSubscription } from "@/lib/types";
import { cn, compactTokens } from "@/lib/utils";
import { durationText, rentalBalance, trialBalance } from "./rental-quota-utils";
import { MeterLegend, QuotaMeter, StatusChip, useMinuteClock, type MeterPart, type RentalTone } from "./rental-ui";

const Quotas = React.createContext<{ rows: RentalQuota[]; ready: boolean; failed: boolean; refresh: () => void }>({
  rows: [],
  ready: false,
  failed: false,
  refresh: () => {},
});

// The parent is remounted on login-context changes. One request serves the
// whole page, including a concurrently open rental detail.
export function RentalQuotaProvider({
  enabled,
  revision,
  children,
}: {
  enabled: boolean;
  revision: number;
  children: React.ReactNode;
}) {
  const [rows, setRows] = React.useState<RentalQuota[]>([]);
  const [ready, setReady] = React.useState(false);
  const [failed, setFailed] = React.useState(false);
  const [key, refresh] = React.useReducer((n) => n + 1, 0);
  React.useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    let loading = false;
    async function load() {
      if (loading || document.hidden) return;
      loading = true;
      try {
        const result = await shareRentalQuotas(controller.signal);
        if (!controller.signal.aborted) {
          setRows(result);
          setReady(true);
          setFailed(false);
        }
      } catch {
        if (!controller.signal.aborted) {
          setFailed(true);
          setRows((previous) => previous.map((q) => ({ ...q, slots: 0, fresh: false, state: "stale" })));
        }
      } finally {
        loading = false;
      }
    }
    void load();
    const timer = window.setInterval(load, 15_000);
    document.addEventListener("visibilitychange", load);
    return () => {
      controller.abort();
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", load);
    };
  }, [enabled, revision, key]);
  return <Quotas.Provider value={{ rows: enabled ? rows : [], ready, failed: enabled && failed, refresh }}>{children}</Quotas.Provider>;
}

function money(cents: number) {
  return "$" + (cents / 100).toFixed(2);
}

function quotaAmount(value: string | null | undefined, unit: RentalQuota["unit"], locale: string) {
  if (value == null) return "—";
  return unit === "picos" ? formatQuotaPicos(value) : compactTokens(Number(value), locale) + " Tokens";
}

function shortDate(ms: number, locale: string) {
  return new Date(ms).toLocaleDateString(locale, { month: "short", day: "numeric" });
}

function shortDateTime(ms: number, locale: string) {
  return new Date(ms).toLocaleString(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

/** The one thing to say about this allowance right now. Null when it is simply usable. */
function quotaNotice(q: RentalQuota, failed: boolean): { tone: RentalTone; key: MessageKey } | null {
  switch (q.state) {
    case "unavailable":
      if (q.issue === "billing_resume_pending") return { tone: "info", key: "rental.state.resuming" };
      return {
        tone: "danger",
        key: q.issue === "offline" ? "rental.state.offline"
          : q.issue === "share_tokens_exhausted" || q.issue === "share_exhausted" ? "rental.state.shareExhausted"
          : "rental.state.unavailable",
      };
    case "stale": return { tone: "warn", key: failed ? "rental.quota.unknown" : "rental.state.stale" };
    case "applying": return { tone: "info", key: "rental.state.applying" };
    case "busy": return { tone: "info", key: "rental.state.busy" };
    case "low": return { tone: "warn", key: "rental.state.low" };
    case "exhausted": return { tone: "danger", key: "rental.state.exhausted" };
    default: return null;
  }
}

const isUsable = (q: RentalQuota) => q.fresh && ["ready", "low", "exhausted"].includes(q.state);
const resetsBeforeEnd = (q: RentalQuota) =>
  !!q.resetMs && (!q.period || q.resetMs < q.period.endMs || q.period.autoRenew);

export function useRentalQuota(shareId: string, leaseId?: string) {
  const { rows, ready, failed, refresh } = React.useContext(Quotas);
  const q = rows.find((row) => row.shareId === shareId && (!leaseId || leaseId === row.id));
  return { q, ready, failed, refresh };
}
type QuotaState = ReturnType<typeof useRentalQuota>;

type ChangeAction = "activate" | "addons" | "change-plan";
type ChangeDraft = {
  action: ChangeAction;
  /** What is being bought or switched to. */
  title: string;
  subject: string;
  price?: string;
  /** Short consequences, one per line. */
  facts: string[];
  body: object;
};

/** One pending change at a time: add-on, paid activation or next period's plan. */
export function useRentalChange({ q, refresh }: QuotaState, onChanged?: () => void) {
  const { session } = useAuth();
  const { t } = useLocaleText();
  const [choice, setChoice] = React.useState<ChangeDraft & { id: string; key: string }>();
  const [busy, setBusy] = React.useState(false);
  const [charging, setCharging] = React.useState(false);
  const [error, setError] = React.useState("");
  const [funding, setFunding] = React.useState<MarketWalletQuoteFunding>();
  const lock = React.useRef(false);
  const current = q && choice?.id === q.id ? choice : undefined;

  const start = (draft: ChangeDraft) => {
    // An add-on keeps the key it was opened with, so a retry returns the same order.
    const key = draft.action === "addons" ? q?.purchaseKey : q?.id;
    if (!q || !key) return;
    setChoice({ ...draft, id: q.id, key });
    setError("");
    setFunding(undefined);
  };
  const submit = async () => {
    if (!current || lock.current) return;
    const auth = readAuthState();
    lock.current = true;
    setBusy(true);
    setError("");
    try {
      await changeShareRental(
        current.id,
        current.action,
        current.action === "addons" ? { ...current.body, requestKey: current.key } : current.body,
      );
      if (!sameLoginContext(auth, readAuthState())) return;
      if (session?.user?.id) notifyMarketBalanceChanged(session.user.id);
      setChoice(undefined);
      setFunding(undefined);
      refresh();
      onChanged?.();
    } catch (e) {
      if (!sameLoginContext(auth, readAuthState())) return;
      if (e instanceof ApiError && e.code === "MARKET_WALLET_REQUIRED" && e.details?.shortfallUnits) {
        setFunding(e.details as MarketWalletQuoteFunding);
      } else {
        setError(e instanceof ApiError && e.code === "MARKET_RENTALS_PAUSED"
          ? t("market.rentalsPaused") : e instanceof Error ? e.message : String(e));
        refresh();
      }
    } finally {
      lock.current = false;
      setBusy(false);
    }
  };
  return {
    current, busy, charging, error, funding, start, submit, setCharging,
    cancel: () => setChoice(undefined),
    funded: () => { setFunding(undefined); refresh(); },
  };
}
type RentalChange = ReturnType<typeof useRentalChange>;

function ChangeConfirm({ change }: { change: RentalChange }) {
  const { t } = useLocaleText();
  const { current, busy, charging, error, funding } = change;
  if (!current) return null;
  return (
    <section aria-label={current.title} className="grid min-w-0 gap-3 rounded-xl border border-slate-300 bg-white p-4 text-left">
      <div className="flex min-w-0 items-end justify-between gap-3">
        <div className="min-w-0">
          <p className="text-xs text-slate-600">{current.title}</p>
          <strong className="block break-words text-lg font-semibold leading-6 tabular-nums text-slate-900">{current.subject}</strong>
        </div>
        {current.price ? <strong className="shrink-0 text-lg font-semibold leading-6 tabular-nums text-slate-900">{current.price}</strong> : null}
      </div>
      {funding ? (
        <InPlaceTopup
          active
          purpose={`${current.title} ${current.subject}`}
          idPrefix={"quota-" + current.key}
          returnPath="/share-market/?view=mine"
          requiredUnits={(BigInt(funding.availableUnits) + BigInt(funding.shortfallUnits)).toString()}
          onBusyChange={change.setCharging}
          onFunded={change.funded}
        />
      ) : (
        <ul className="grid gap-1.5 text-xs leading-4 text-slate-700">
          {current.facts.map((fact) => (
            <li key={fact} className="flex min-w-0 items-start gap-2">
              <Check aria-hidden className="size-3.5 shrink-0 text-emerald-600" />{fact}
            </li>
          ))}
        </ul>
      )}
      {error ? <p role="alert" className="text-xs text-rose-800">{error}</p> : null}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" size="sm" className="h-9" isDisabled={busy || charging} onPress={change.cancel}>{t("common.cancel")}</Button>
        {funding ? null : (
          <Button size="sm" className="h-9" variant="primary" isDisabled={busy} {...preloadOnIntent(preloadTopup)} onPress={() => void change.submit()}>
            {busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
            {t("rental.confirm")}
          </Button>
        )}
      </div>
    </section>
  );
}

function meterTone(q: RentalQuota): RentalTone {
  return !q.fresh ? "idle" : q.state === "exhausted" ? "danger" : q.state === "low" ? "warn" : "ok";
}

/** Compact balance for a Share card. Buying and switching plans live in the rental dialog. */
export function RentalQuotaPanel({ shareId, lease, onManage, preloadManage }: {
  shareId: string;
  lease?: ShareMarketSubscription;
  /** Opens the rental dialog, offered only when the allowance is running out. */
  onManage?: () => void;
  preloadManage?: () => void;
}) {
  const { locale, t } = useLocaleText();
  const { q, failed, refresh } = useRentalQuota(shareId, lease?.id);
  const nowMs = useMinuteClock();
  if (!q) {
    return failed ? (
      <div data-no-row-drawer className="flex w-full items-center justify-between gap-2">
        <StatusChip tone="warn">{t("rental.quota.unknown")}</StatusChip>
        <Button size="sm" className="h-9" variant="ghost" onPress={refresh}>{t("common.retry")}</Button>
      </div>
    ) : null;
  }
  const notice = quotaNotice(q, failed);
  const balance = q.fresh && q.phase !== "trial" ? rentalBalance(q, nowMs) : null;
  const trial = q.fresh ? trialBalance(q.trial ?? null) : null;
  const trialText = (value: string) => trial?.usd ? formatUsdLimit(value) : compactTokens(Number(value), locale) + " Tokens";
  const shown = balance
    ? { left: quotaAmount(balance.remaining, q.unit, locale), total: quotaAmount(balance.total, q.unit, locale), percent: balance.percent }
    : trial ? { left: trialText(trial.remaining), total: trialText(trial.total), percent: trial.percent } : null;
  const canAdd = isUsable(q) && ["low", "exhausted"].includes(q.state) && !!q.plan?.addon && q.slots > 0 && !!q.purchaseKey;
  if (!shown && !notice && !q.plan?.name && q.phase !== "trial") return null;
  return (
    <div data-no-row-drawer className="grid w-full min-w-0 gap-1.5 text-xs text-slate-700" onClick={(event) => event.stopPropagation()}>
      <div className="flex min-w-0 items-center justify-between gap-2">
        <span className="min-w-0 truncate" title={q.plan?.name}>{q.plan?.name || t(q.phase === "trial" ? "rental.trial.budget" : "rental.quota.left")}</span>
        {notice ? <StatusChip tone={notice.tone}>{t(notice.key)}</StatusChip>
          : q.phase === "trial" ? <StatusChip tone="info">{t("rental.status.trial")}</StatusChip> : null}
      </div>
      {shown ? (
        <>
          <p className="flex min-w-0 flex-wrap items-baseline gap-x-1.5 tabular-nums">
            <strong className="text-base font-semibold leading-5 text-slate-900">{shown.left}</strong>
            <span className="text-[11px] text-slate-600">/ {shown.total}</span>
            {balance && resetsBeforeEnd(q) && q.resetMs! > nowMs ? (
              <span className="ml-auto text-[11px] text-slate-600">{t("rental.quota.resets", { time: durationText(q.resetMs! - nowMs, locale) })}</span>
            ) : null}
          </p>
          <QuotaMeter label={t("rental.quota.left")} percent={shown.percent}
            parts={balance
              ? [{ percent: balance.basePercent, tone: meterTone(q) }, { percent: balance.extraPercent, tone: "info" }]
              : [{ percent: shown.percent, tone: shown.percent > 20 ? "ok" : "warn" }]} />
        </>
      ) : null}
      {canAdd && onManage ? (
        <Button size="sm" variant="outline" className="h-9 w-full" {...preloadOnIntent(preloadManage)} onPress={onManage}>
          <Plus aria-hidden className="size-3.5" />{t("rental.addon.title")}
        </Button>
      ) : null}
    </div>
  );
}

/** The headline of the rental dialog: how much is left, how full, and the way to get more. */
export function RentalQuotaHero({ lease, quota, change }: {
  lease: ShareMarketSubscription;
  quota: QuotaState;
  change: RentalChange;
}) {
  const { locale, t } = useLocaleText();
  const nowMs = useMinuteClock();
  const { q, ready, failed, refresh } = quota;
  if (!q) {
    if (ready && !failed) return null;
    return failed ? (
      <section className="flex min-w-0 items-center justify-between gap-3 rounded-xl border border-slate-300 bg-slate-50 p-4">
        <span role="status" className="text-sm text-slate-700">{t("rental.quota.unknown")}</span>
        <Button size="sm" variant="outline" className="h-9" onPress={refresh}><RefreshCw aria-hidden className="size-3.5" />{t("common.retry")}</Button>
      </section>
    ) : <div role="status" aria-label={t("common.loading")} className="h-32 rounded-xl border border-slate-300 bg-slate-50 motion-safe:animate-pulse" />;
  }
  const trialing = q.phase === "trial";
  const notice = quotaNotice(q, failed);
  const balance = q.fresh && !trialing ? rentalBalance(q, nowMs) : null;
  const trial = q.fresh && trialing ? trialBalance(q.trial ?? lease.trial ?? null) : null;
  const trialText = (value: string) => trial?.usd ? formatUsdLimit(value) : compactTokens(Number(value), locale) + " Tokens";
  const trialSeconds = lease.walletContract?.trialSecondsRemaining ?? 0;
  const addon = q.plan?.addon;
  const { period } = q;
  const addonUnits = addon ? addon.amount + (q.unit === "picos" ? "000000" : "") : "";
  const canBuy = isUsable(q) && !!addon && !!period && q.slots > 0 && !!q.purchaseKey;
  const headline = trialing ? t("rental.trial.hours", { hours: trialHours(trialSeconds, locale) })
    : !q.limit ? t("rental.quota.unlimited")
    : balance ? quotaAmount(balance.remaining, q.unit, locale) : "—";
  const parts: MeterPart[] = balance ? [
    { percent: balance.basePercent, tone: meterTone(q) },
    { percent: balance.extraPercent, tone: "info" },
    { percent: balance.heldPercent, tone: "idle" },
  ] : trial ? [{ percent: trial.percent, tone: trial.percent > 20 ? "ok" : "warn" }] : [];
  const percent = balance?.percent ?? trial?.percent;
  const split = balance && (Number(balance.extra) > 0 || Number(balance.held) > 0) ? balance : null;
  const stockNote = !addon || !period || !isUsable(q) ? ""
    : q.slots > 0 ? t("rental.addon.stock", { count: q.slots })
    : Number(q.pending) > 0 ? t("rental.addon.wait")
    : period.endMs <= nowMs + 60_000 ? t("rental.addon.closing")
    : t("rental.addon.none");
  const changing = change.current?.action;
  const buyAddon = () => {
    if (!addon || !period) return;
    change.start({
      action: "addons",
      title: t("rental.addon.title"),
      subject: "+" + quotaAmount(addonUnits, q.unit, locale),
      price: money(addon.priceMinor),
      facts: [t("rental.addon.order"), t("rental.addon.refund", { date: shortDateTime(period.endMs, locale) }), t("rental.addon.once")],
      body: { periodId: period.id, priceMinor: addon.priceMinor, amount: addonUnits },
    });
  };
  return (
    <section className="grid min-w-0 gap-3 rounded-xl border border-slate-300 bg-slate-50 p-4">
      <div className="flex min-h-5 min-w-0 items-center justify-between gap-2">
        <h3 className="text-xs font-medium text-slate-600">{t(trialing ? "rental.trial.left" : "rental.quota.left")}</h3>
        {notice ? <StatusChip tone={notice.tone}>{t(notice.key)}</StatusChip> : null}
      </div>
      <div className="flex min-w-0 items-end justify-between gap-3">
        <p className="min-w-0 break-words tabular-nums">
          <strong className="text-3xl font-semibold leading-9 tracking-tight text-slate-900">{headline}</strong>
          {balance ? <span className="ml-2 whitespace-nowrap text-sm text-slate-600">{t("rental.quota.of", { total: quotaAmount(balance.total, q.unit, locale) })}</span> : null}
        </p>
        {balance ? <span className="shrink-0 text-lg font-semibold leading-8 tabular-nums text-slate-700">{Math.ceil(balance.percent)}%</span> : null}
      </div>
      {percent != null ? (
        <QuotaMeter size="lg" percent={percent} parts={parts} label={t(trialing ? "rental.trial.budget" : "rental.quota.left")} />
      ) : null}
      {split || trial || (balance && resetsBeforeEnd(q) && q.resetMs! > nowMs) || !q.fresh ? (
        <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-xs text-slate-600">
          {split ? <MeterLegend tone={meterTone(q)} label={t("rental.quota.base")} value={quotaAmount(split.base, q.unit, locale)} /> : null}
          {split && Number(split.extra) > 0 ? <MeterLegend tone="info" label={t("rental.quota.extra")} value={quotaAmount(split.extra, q.unit, locale)} /> : null}
          {split && Number(split.held) > 0 ? <MeterLegend tone="idle" label={t("rental.quota.held")} value={quotaAmount(split.held, q.unit, locale)} /> : null}
          {trial ? <span className="tabular-nums">{t("rental.trial.budget")} <b className="font-semibold text-slate-900">{trialText(trial.remaining)}</b> / {trialText(trial.total)}</span> : null}
          {balance && resetsBeforeEnd(q) && q.resetMs! > nowMs ? (
            <span className="ml-auto" title={shortDateTime(q.resetMs!, locale)}>{t("rental.quota.resets", { time: durationText(q.resetMs! - nowMs, locale) })}</span>
          ) : null}
          {!q.fresh ? (
            <>
              {q.syncedAtMs > 0 ? <span>{t("rental.quota.synced", { time: shortDateTime(q.syncedAtMs, locale) })}</span> : null}
              <Button size="sm" variant="outline" className="ml-auto h-9" onPress={refresh}><RefreshCw aria-hidden className="size-3.5" />{t("common.retry")}</Button>
            </>
          ) : null}
        </div>
      ) : null}
      {changing === "addons" || changing === "activate" ? <ChangeConfirm change={change} /> : (canBuy || stockNote || (q.canActivate && q.state === "trial")) ? (
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-slate-200 pt-3">
          {canBuy ? (
            <Button size="sm" variant="outline" className="h-9" onPress={buyAddon}>
              <Plus aria-hidden className="size-4" />
              {t("rental.addon.buy", { amount: quotaAmount(addonUnits, q.unit, locale) })}
              <span className="tabular-nums text-slate-600">{money(addon!.priceMinor)}</span>
            </Button>
          ) : null}
          {q.canActivate && q.state === "trial" ? (
            <Button size="sm" variant="outline" className="h-9" onPress={() => change.start({
              action: "activate",
              title: t("rental.activate.title"),
              subject: q.plan?.name || t("rental.activate.action"),
              price: money(lease.cyclePriceMinor ?? lease.dailyRateMinor ?? 0),
              facts: [t("rental.activate.endsTrial"), ...(lease.cyclePriceMinor != null ? [t("rental.activate.charge")] : [])],
              body: {},
            })}>
              <Zap aria-hidden className="size-4" />{t("rental.activate.action")}
            </Button>
          ) : null}
          {stockNote ? <span className="text-xs text-slate-600">{stockNote}</span> : null}
        </div>
      ) : null}
    </section>
  );
}

/** Next period's plan, shown as cards to compare rather than a list of sentences. */
export function RentalPlanRow({ quota, change }: { quota: QuotaState; change: RentalChange }) {
  const { locale, t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const { q } = quota;
  const period = q?.period;
  const plans = q?.change;
  if (!q || !period || !plans || (!plans.selected && !(isUsable(q) && plans.options.length))) return null;
  const chosen = plans.options.find((option) => option.id === plans.selected);
  const nameOf = (option: (typeof plans.options)[number]) => option.plan.name || allowance(option);
  const allowance = (option: (typeof plans.options)[number]) =>
    option.usd ? formatUsdLimit(option.usd) : option.tokens ? compactTokens(option.tokens, locale) + " Tokens" : t("rental.quota.unlimited");
  const effective = t("rental.change.effective", { date: shortDate(period.endMs, locale) });
  const confirming = change.current?.action === "change-plan";
  const expanded = open || confirming;
  return (
    <DetailRow
      icon={ArrowLeftRight}
      title={t("rental.change.title")}
      hint={plans.selected
        ? <><b className="font-semibold text-sky-800">{t("rental.change.reserved")}{chosen ? ` ${nameOf(chosen)} · ${money(chosen.price)}` : ""}</b> · {effective}</>
        : t("rental.change.keep")}
      action={(
        <Button size="sm" variant="outline" className="h-9" aria-expanded={expanded} isDisabled={confirming} onPress={() => setOpen(!open)}>
          {t(expanded ? "rental.change.hide" : "rental.change.pick")}
        </Button>
      )}
    >
      {confirming ? <ChangeConfirm change={change} /> : expanded ? (
        <div className="grid gap-2">
          <div className="grid gap-2 sm:grid-cols-2">
            {plans.options.map((option) => {
              const selected = option.id === plans.selected;
              return (
                <button key={option.id} type="button" aria-pressed={selected} disabled={selected}
                  onClick={() => change.start({
                    action: "change-plan",
                    title: t("rental.change.title"),
                    subject: nameOf(option),
                    price: money(option.price),
                    facts: [effective, t("rental.change.current"), t("rental.change.price")],
                    body: { periodId: period.id, seatId: option.id, revision: option.revision },
                  })}
                  className={cn(
                    "grid min-w-0 content-start gap-1 rounded-lg border px-3 py-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                    selected ? "border-sky-300 bg-sky-50" : "border-slate-300 bg-white hover:border-slate-400 hover:bg-slate-50",
                  )}>
                  <span className="flex min-w-0 items-baseline justify-between gap-2">
                    <strong className="min-w-0 truncate text-sm font-semibold text-slate-900">{nameOf(option)}</strong>
                    <strong className="shrink-0 text-sm font-semibold tabular-nums text-slate-900">{money(option.price)}</strong>
                  </span>
                  <span className="flex min-w-0 flex-wrap items-center gap-x-2 text-xs tabular-nums text-slate-600">
                    {option.plan.name ? <span>{allowance(option)}</span> : null}
                    <span>{t("shareMarket.parallelShort", { value: option.parallel ?? "∞" })}</span>
                    {selected ? <b className="ml-auto inline-flex items-center gap-1 font-semibold text-sky-800"><Check aria-hidden className="size-3.5" />{t("rental.change.reserved")}</b> : null}
                  </span>
                </button>
              );
            })}
          </div>
          {plans.selected ? (
            <Button size="sm" variant="ghost" className="h-9 justify-self-end" onPress={() => change.start({
              action: "change-plan",
              title: t("rental.change.title"),
              subject: t("rental.change.cancel"),
              facts: [t("rental.change.cancelNote")],
              body: { periodId: period.id, seatId: null },
            })}>{t("rental.change.cancel")}</Button>
          ) : null}
        </div>
      ) : null}
    </DetailRow>
  );
}

export function RentalAddonHistory({ orders }: { orders?: RentalAddonOrder[] }) {
  const { locale, t } = useLocaleText();
  if (!orders?.length) return null;
  const status = (order: RentalAddonOrder): { tone: RentalTone; text: string } => {
    if (order.status === "settled") {
      return order.refundedUnits
        ? { tone: "ok", text: t("rental.addon.status.refunded", { amount: formatUnitsCentsDown(String(order.refundedUnits), "$", locale) }) }
        : { tone: "idle", text: t("rental.addon.status.settled") };
    }
    if (order.status === "failed") return { tone: "idle", text: t("rental.addon.status.failed") };
    if (order.status === "pending") return { tone: "warn", text: t("rental.addon.status.pending") };
    return order.endMs <= Date.now()
      ? { tone: "warn", text: t("rental.addon.status.settling") }
      : { tone: "info", text: t("rental.addon.status.active") };
  };
  return (
    <DetailDisclosure icon={History} title={t("rental.addon.history")} hint={String(orders.length)}>
      <ul className="grid divide-y divide-slate-200">
        {orders.map((order) => {
          const { tone, text } = status(order);
          const total = Number(order.amount);
          const percent = total > 0 ? Math.min(100, (Number(order.used) / total) * 100) : 0;
          return (
            <li key={order.id} className="grid min-w-0 gap-1.5 py-3 text-xs text-slate-600 first:pt-0 last:pb-0">
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                <span className="tabular-nums">
                  <strong className="text-sm font-semibold text-slate-900">+{quotaAmount(order.amount, order.unit, locale)}</strong> · {money(order.priceMinor)}
                </span>
                <StatusChip tone={tone}>{text}</StatusChip>
              </div>
              {order.status === "active" || order.status === "settled" ? (
                <QuotaMeter label={t("rental.addon.used", { used: quotaAmount(order.used, order.unit, locale) })} percent={percent} parts={[{ percent, tone: "idle" }]} />
              ) : null}
              <div className="flex min-w-0 flex-wrap justify-between gap-x-3 tabular-nums">
                <span>{t("rental.addon.used", { used: quotaAmount(order.used, order.unit, locale) })}</span>
                <span>{shortDateTime(Date.parse(order.createdAt), locale)} – {shortDateTime(order.endMs, locale)}</span>
              </div>
              <p className="select-all break-all font-mono text-[11px] text-slate-500" title={t("rental.addon.orderId")}>{order.id}</p>
            </li>
          );
        })}
      </ul>
    </DetailDisclosure>
  );
}
