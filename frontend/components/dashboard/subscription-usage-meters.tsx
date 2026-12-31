"use client";

import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  compactUsd, exactUsd, meterShape, percentText, subscriptionProviderName, visibleUsage,
  type SubscriptionUsage, type SubscriptionWindow,
} from "@/lib/subscription-usage";
import { cn, formatDateTime } from "@/lib/utils";

function Meter({ window }: { window: SubscriptionWindow }) {
  const { locale, t } = useLocaleText();
  const label = t("dashboard.subscription.window", { days: window.days });
  const total = window.budgetMicros;
  const used = (window.partial ? "≥" : "") + compactUsd(window.usedMicros, locale);
  const exact = window.partial
    ? t("dashboard.subscription.atLeast", { amount: exactUsd(window.usedMicros, locale) })
    : exactUsd(window.usedMicros, locale);
  if (total == null) {
    return (
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-2" title={exact}>
        <span className="text-muted-foreground">{label}</span>
        <strong className="tabular-nums">{used}</strong>
      </div>
    );
  }
  const percent = percentText(window.usedMicros, total);
  const over = window.usedMicros > total;
  const shape = meterShape(window.usedMicros, total);
  const summary = t("dashboard.subscription.of", { used: exact, total: exactUsd(total, locale), percent });
  return (
    <div className="min-w-0" title={summary}>
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-2">
        <span className="text-muted-foreground">{label}</span>
        <span className="tabular-nums">
          <strong>{used}</strong>
          <span className="text-muted-foreground"> / {compactUsd(total, locale)}</span>
          <strong className={cn("ml-1.5", over ? "text-amber-700" : "text-slate-700")}>{percent}</strong>
        </span>
      </div>
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={Math.max(total, window.usedMicros)}
        aria-valuenow={window.usedMicros}
        aria-valuetext={summary}
        data-over={over || undefined}
        className="mt-1 flex h-1.5 gap-0.5 overflow-hidden rounded-full bg-slate-100"
      >
        <div
          className={cn("h-full shrink-0 bg-primary/70", over ? "rounded-l-full" : "rounded-full")}
          style={{ width: over ? `calc(${shape.within}% - 2px)` : `${shape.within}%`, minWidth: window.usedMicros > 0 ? 3 : 0 }}
        />
        {over ? <div className="h-full min-w-[3px] flex-1 rounded-r-full bg-amber-500" /> : null}
      </div>
    </div>
  );
}

/** What the subscriptions behind a Share ran in the last 7 and 30 days. */
export function SubscriptionUsageMeters({ usage, className, detailed = false }: {
  usage?: SubscriptionUsage[];
  className?: string;
  /** In a dialog: name every plan and write the notes out instead of behind an ⓘ. */
  detailed?: boolean;
}) {
  const { locale, t } = useLocaleText();
  const accounts = visibleUsage(usage);
  if (!accounts.length) return null;
  return (
    <div className={cn("grid min-w-0", detailed ? "gap-4 text-sm" : "gap-2.5 pb-1 text-[11px]", className)} data-subscription-usage>
      {accounts.map((account, index) => {
        const plan = account.planLabel ?? subscriptionProviderName(account.providerType);
        const unpriced = account.unpricedModels ?? [];
        const partial = account.windows.some((window) => window.partial);
        const since = account.windows.find((window) => window.since)?.since;
        const notes = (
          <span className={cn("grid gap-1.5 text-left", detailed && "text-xs leading-relaxed text-muted-foreground")}>
            <span>{t("dashboard.subscription.basis")}</span>
            <span>
              {account.cycleMicros != null && account.cycleDays != null
                ? t("dashboard.subscription.budget", { plan, days: account.cycleDays, amount: exactUsd(account.cycleMicros, locale) })
                : account.planLabel ? t("dashboard.subscription.noBudget", { plan }) : t("dashboard.subscription.noPlan")}
            </span>
            {account.windows.some((window) => window.budgetMicros != null && window.usedMicros > window.budgetMicros)
              ? <span>{t("dashboard.subscription.over")}</span> : null}
            {unpriced.length ? <span className="break-words">{t("dashboard.subscription.unpriced", { models: unpriced.join(", ") })}</span>
              : partial ? <span>{t("dashboard.subscription.uncounted")}</span> : null}
            {since ? <span>{t("dashboard.subscription.since", { date: new Date(since * 1000).toLocaleDateString(locale) })}</span> : null}
            <span className="opacity-80">{t("dashboard.subscription.asOf", { time: formatDateTime(account.asOf * 1000, locale) })}</span>
          </span>
        );
        return (
          <section key={index} className="grid min-w-0 gap-1.5" aria-label={`${t("dashboard.subscription.title")} · ${plan}`}>
            <div className="flex min-w-0 items-center gap-0.5">
              {/* The card's account panel names the plan already; two accounts need telling apart. */}
              <span className="min-w-0 truncate font-medium text-slate-700" title={plan}>
                {detailed ? `${t("dashboard.subscription.title")} · ${plan}` : accounts.length > 1 ? plan : t("dashboard.subscription.title")}
              </span>
              {detailed ? null : <InfoHint label={t("dashboard.subscription.more")}>{notes}</InfoHint>}
            </div>
            {account.windows.map((window) => <Meter key={window.days} window={window} />)}
            {detailed ? notes : null}
          </section>
        );
      })}
    </div>
  );
}
