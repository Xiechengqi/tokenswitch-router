"use client";

import { Alert, Button } from "@heroui/react";
import { Check, Loader2, RefreshCw } from "lucide-react";
import * as React from "react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getSubscriptionBudgets, saveSubscriptionBudget } from "@/lib/api";
import {
  budgetInput, budgetOver, exactUsd, median, parseBudgetUsd, subscriptionProviderName,
  type SubscriptionBudgets, type SubscriptionTier,
} from "@/lib/subscription-usage";
import { cn } from "@/lib/utils";

const DEFAULT_CYCLE = 7;
const FIELD = "h-9 w-full min-w-0 rounded-md border border-input bg-background px-2.5 text-sm tabular-nums focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-60 aria-[invalid=true]:border-danger";
const COLUMNS = "sm:grid-cols-[minmax(0,1.5fr)_6.5rem_8.5rem_minmax(0,1fr)_minmax(0,1.4fr)_4.5rem]";

function TierRow({ tier, canEdit, onSaved }: {
  tier: SubscriptionTier; canEdit: boolean; onSaved: (next: SubscriptionBudgets) => void;
}) {
  const { locale, t } = useLocaleText();
  const { budget } = tier;
  const [cycle, setCycle] = React.useState(String(budget?.cycleDays ?? DEFAULT_CYCLE));
  const [usd, setUsd] = React.useState(budgetInput(budget?.usdMicros));
  const [busy, setBusy] = React.useState(false);
  const [saved, setSaved] = React.useState(false);
  const [error, setError] = React.useState("");
  const id = React.useId();
  // Someone else's save, or our own, replaces what is on screen.
  React.useEffect(() => {
    setCycle(String(budget?.cycleDays ?? DEFAULT_CYCLE));
    setUsd(budgetInput(budget?.usdMicros));
  }, [budget?.updatedMs, budget?.cycleDays, budget?.usdMicros]);
  React.useEffect(() => {
    if (!saved) return;
    const timer = window.setTimeout(() => setSaved(false), 2000);
    return () => window.clearTimeout(timer);
  }, [saved]);

  const micros = parseBudgetUsd(usd);
  const days = /^\d{1,2}$/.test(cycle.trim()) ? Number(cycle) : 0;
  const cycleValid = days >= 1 && days <= 31;
  const dirty = micros !== budget?.usdMicros || (micros != null && days !== budget?.cycleDays);
  const measured = median(tier.measuredDailyMicros);
  const invalid = micros === null ? t("settings.subscriptionBudgets.invalidUsd")
    : !cycleValid ? t("settings.subscriptionBudgets.invalidCycle") : "";

  const save = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!dirty || invalid || busy) return;
    setBusy(true); setError("");
    try {
      const next = await saveSubscriptionBudget({
        providerType: tier.providerType, planKey: tier.planKey, planLabel: tier.planLabel, cycleDays: days,
        ...(micros != null ? { usdMicros: micros } : {}),
        ...(budget ? { version: budget.updatedMs } : {}),
      });
      setSaved(true);
      onSaved(next);
    } catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };
  const edit = (set: (value: string) => void) => (event: React.ChangeEvent<HTMLInputElement>) => {
    set(event.target.value); setError(""); setSaved(false);
  };
  const label = "text-[11px] text-muted-foreground sm:sr-only";
  return (
    <form onSubmit={save} aria-label={tier.planLabel} className={cn("grid grid-cols-2 items-center gap-x-3 gap-y-2 border-t border-slate-200 px-3 py-3 text-sm", COLUMNS)}>
      <div className="col-span-2 min-w-0 sm:col-span-1">
        <div className="flex min-w-0 items-center gap-1.5">
          <span className="min-w-0 break-words font-medium">{tier.planLabel}</span>
          {tier.recognized ? null : (
            <InfoHint label={t("settings.subscriptionBudgets.unknown")} trigger={
              <span className="rounded bg-amber-100 px-1.5 py-0.5 text-[10px] font-medium text-amber-800">{t("settings.subscriptionBudgets.unknown")}</span>
            }>{t("settings.subscriptionBudgets.unknownHint", { plan: tier.planLabel })}</InfoHint>
          )}
        </div>
        <div className="text-xs text-muted-foreground">{t("settings.subscriptionBudgets.shares", { count: tier.shares })}</div>
      </div>
      <div className="grid gap-1">
        <label htmlFor={`${id}-cycle`} className={label}>{t("settings.subscriptionBudgets.cycle")}</label>
        {canEdit ? <input id={`${id}-cycle`} className={FIELD} inputMode="numeric" value={cycle} disabled={busy}
          aria-invalid={!cycleValid} aria-describedby={invalid || error ? `${id}-error` : undefined} onChange={edit(setCycle)} />
          : <span className="tabular-nums">{budget?.cycleDays ?? "—"}</span>}
      </div>
      <div className="grid gap-1">
        <label htmlFor={`${id}-usd`} className={label}>{t("settings.subscriptionBudgets.usd")}</label>
        {canEdit ? (
          <div className="relative">
            <span aria-hidden className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-sm text-muted-foreground">$</span>
            <input id={`${id}-usd`} className={cn(FIELD, "pl-6")} inputMode="decimal" value={usd} disabled={busy}
              placeholder={t("settings.subscriptionBudgets.unset")} aria-invalid={micros === null}
              aria-describedby={invalid || error ? `${id}-error` : undefined} onChange={edit(setUsd)} />
          </div>
        ) : <span className="tabular-nums">{budget ? exactUsd(budget.usdMicros, locale) : t("settings.subscriptionBudgets.unset")}</span>}
      </div>
      <div className="grid min-w-0 gap-1">
        <span className={label}>{t("settings.subscriptionBudgets.month")}</span>
        <span className="tabular-nums text-slate-700">{micros != null && cycleValid ? exactUsd(budgetOver(micros, days, 30), locale) : "—"}</span>
      </div>
      <div className="grid min-w-0 gap-1">
        <span className={label}>{t("settings.subscriptionBudgets.measured")}</span>
        <span className="text-xs tabular-nums text-muted-foreground">
          {measured != null ? t("settings.subscriptionBudgets.measuredValue", {
            amount: exactUsd(Math.round((measured * (cycleValid ? days : DEFAULT_CYCLE)) / 1e6) * 1e6, locale), count: tier.measuredDailyMicros.length,
          }) : "—"}
        </span>
      </div>
      {canEdit ? (
        <div className="col-span-2 flex justify-end sm:col-span-1">
          {dirty || busy ? (
            <Button type="submit" size="sm" variant="primary" className="h-9" isDisabled={busy || !!invalid}>
              {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : null}{t("common.save")}
            </Button>
          ) : saved ? (
            <span role="status" className="inline-flex h-9 items-center gap-1 text-xs text-emerald-700"><Check className="h-3.5 w-3.5" />{t("settings.subscriptionBudgets.saved")}</span>
          ) : null}
        </div>
      ) : null}
      {invalid || error ? <p id={`${id}-error`} role="alert" className="col-span-full text-xs text-red-700">{error || invalid}</p> : null}
    </form>
  );
}

export function SubscriptionBudgetsPanel() {
  const { t } = useLocaleText();
  const [data, setData] = React.useState<SubscriptionBudgets | null>(null);
  const [loading, setLoading] = React.useState(true);
  const [error, setError] = React.useState("");
  const load = React.useCallback(async () => {
    setLoading(true); setError("");
    try { setData(await getSubscriptionBudgets()); }
    catch (cause) { setError(cause instanceof Error ? cause.message : String(cause)); }
    finally { setLoading(false); }
  }, []);
  React.useEffect(() => { void load(); }, [load]);

  const groups = React.useMemo(() => {
    const found = new Map<string, SubscriptionTier[]>();
    for (const tier of data?.tiers ?? []) found.set(tier.providerType, [...(found.get(tier.providerType) ?? []), tier]);
    // OpenAI first, then whatever has the most Shares.
    const weight = (type: string, tiers: SubscriptionTier[]) =>
      (type === "codex_oauth" ? 1e6 : 0) + tiers.reduce((sum, tier) => sum + tier.shares, 0);
    return [...found].sort((a, b) => weight(b[0], b[1]) - weight(a[0], a[1]));
  }, [data]);

  return (
    <section className="grid gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="font-display text-2xl">{t("settings.subscriptionBudgets.title")}</h2>
        <Button size="sm" variant="outline" className="h-9" onClick={() => void load()} isDisabled={loading}>
          {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}{t("common.reload")}
        </Button>
      </div>
      <div className="grid max-w-3xl gap-1 text-sm text-muted-foreground">
        <p>{t("settings.subscriptionBudgets.description")}</p>
        {data ? <p>{t(data.canEdit ? "settings.subscriptionBudgets.empty" : "settings.subscriptionBudgets.readOnly")}</p> : null}
        {data?.tiers.some((tier) => tier.measuredDailyMicros.length) ? <p>{t("settings.subscriptionBudgets.measuredHint")}</p> : null}
      </div>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {groups.map(([type, tiers]) => (
        <section key={type} className="grid gap-2" aria-labelledby={`budget-${type}`}>
          <h3 id={`budget-${type}`} className="text-xs font-semibold uppercase tracking-wide text-slate-500">{subscriptionProviderName(type)}</h3>
          <div className="rounded-lg border border-slate-200 bg-white">
            <div aria-hidden className={cn("hidden items-center gap-x-3 px-3 py-2 text-xs text-muted-foreground sm:grid", COLUMNS)}>
              <span>{t("settings.subscriptionBudgets.plan")}</span>
              <span>{t("settings.subscriptionBudgets.cycle")}</span>
              <span>{t("settings.subscriptionBudgets.usd")}</span>
              <span>{t("settings.subscriptionBudgets.month")}</span>
              <span>{t("settings.subscriptionBudgets.measured")}</span>
            </div>
            {tiers.map((tier) => <TierRow key={tier.planKey} tier={tier} canEdit={!!data?.canEdit} onSaved={setData} />)}
          </div>
        </section>
      ))}
    </section>
  );
}
