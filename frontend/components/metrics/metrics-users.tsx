"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ArrowRight } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { UsageChips, bucketLabel, usageHeading, type Translate } from "@/components/dashboard/account-usage-shared";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, getMetricsUsers } from "@/lib/api";
import type { MetricsUser, MetricsUsersPeriod, MetricsUsersResponse } from "@/lib/types";
import { formatDateTime, formatNumber } from "@/lib/utils";
import { metricsRefreshMs, refreshReading, type MetricsReading } from "./metrics-utils";

type Reading = MetricsReading<MetricsUsersResponse>;
type Text = { locale: string; t: Translate };
type Lists = MetricsUsersResponse["lists"];
const groups = ["notTried", "notWorking", "gone"] as const;
const steps = ["registered", "tried", "succeeded", "cameBack"] as const;
const section = "grid min-w-0 gap-2 border-t border-slate-200 pt-5";

export function MetricsUsers({ autoRefresh, reload }: { autoRefresh: boolean; reload: number }) {
  const { locale, t } = useLocaleText();
  const { refresh: refreshAuth } = useAuth();
  const [period, setPeriod] = React.useState<MetricsUsersPeriod>("7d");
  const [readings, setReadings] = React.useState<Partial<Record<MetricsUsersPeriod, Reading>>>({});
  const [tick, refresh] = React.useReducer((n) => n + 1, 0);
  const reading = readings[period];

  React.useEffect(() => {
    let current = true;
    void getMetricsUsers(period).then((data) => {
      if (current) setReadings((last) => ({
        ...last, [period]: refreshReading(null, period, { data, at: data.sampledAt }),
      }));
    }).catch((error) => {
      if (!current) return;
      if (error instanceof ApiError && (error.status === 401 || error.status === 403)) {
        setReadings({ [period]: refreshReading(null, period, null) });
        void refreshAuth().catch(() => undefined);
        return;
      }
      setReadings((last) => ({ ...last, [period]: refreshReading(last[period] ?? null, period, null) }));
    });
    return () => { current = false; };
  }, [period, tick, reload, refreshAuth]);

  // Start the next minute after the previous response, just like the view cache.
  React.useEffect(() => {
    if (!autoRefresh || !reading) return;
    const timer = window.setTimeout(refresh, metricsRefreshMs("users", period));
    return () => window.clearTimeout(timer);
  }, [autoRefresh, period, reading, reload]);

  return <UsersPanel period={period} onPeriod={setPeriod} reading={reading} locale={locale} t={t} />;
}

export function UsersPanel({ period, onPeriod, reading, locale, t }: Text & {
  period: MetricsUsersPeriod; onPeriod: (period: MetricsUsersPeriod) => void; reading?: Reading;
}) {
  const data = reading?.data;
  return (
    <div className="grid min-w-0 gap-5">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h2 className={usageHeading}>{t("metrics.tab.users")}
          {data && <span className="ml-1.5 tabular-nums text-slate-400">{formatNumber(data.totalUsers, locale)}</span>}
        </h2>
        <UsageChips options={["7d", "30d"] as const} value={period} onChange={onPeriod}
          label={t("account.usage.periodLabel")} text={(p) => t(`account.usage.period.${p}`)} />
      </div>
      {reading?.failed && <Alert status="warning">{reading.at == null ? t("metrics.refreshUnavailable")
        : t("metrics.refreshUnavailableAt", { time: formatDateTime(reading.at * 1000, locale) })}</Alert>}
      {!reading && <p role="status" className="text-sm text-slate-600">{t("common.loading")}</p>}
      {data && <>
        <NewUsers data={data} locale={locale} t={t} />
        <DailyUsers key={period} data={data} locale={locale} t={t} />
        <People lists={data.lists} now={data.sampledAt} locale={locale} t={t} />
      </>}
    </div>
  );
}

function NewUsers({ data, locale, t }: Text & { data: MetricsUsersResponse }) {
  const counts = data.steps;
  return (
    <section className="grid min-w-0 gap-2" aria-labelledby="user-steps">
      <h3 id="user-steps" className={usageHeading}>{t("metrics.users.steps")}</h3>
      {counts.registered > 0 ? (
        <ol className="grid min-w-0 grid-cols-1 gap-4 sm:grid-cols-4">
          {steps.map((step, index) => (
            <li key={step} className="relative grid min-w-0 gap-1 rounded-xl border bg-card p-3">
              <strong className="text-2xl font-semibold tabular-nums">{formatNumber(counts[step], locale)}</strong>
              <span className="text-sm text-slate-700">{t(`metrics.users.${step}`)}</span>
              <div aria-hidden className="mt-1 h-1 self-end overflow-hidden rounded bg-slate-100">
                <div className="h-full rounded bg-sky-600" style={{ width: `${counts[step] / counts.registered * 100}%` }} />
              </div>
              {index < 3 && <ArrowRight aria-hidden className="absolute -bottom-4 left-1/2 size-3.5 rotate-90 text-slate-500 sm:-right-4 sm:bottom-1/2 sm:left-auto sm:translate-y-1/2 sm:rotate-0" />}
            </li>
          ))}
        </ol>
      ) : !counts.tooOld && <p className="text-sm text-slate-600">{t("metrics.users.noNew", { days: data.daily.length })}</p>}
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs leading-5 text-slate-600">
        {(["spent", "tooEarly", "tooOld"] as const).map((key) => counts[key] > 0 && (
          <span key={key}>{t(`metrics.users.${key}`, { n: formatNumber(counts[key], locale) })}</span>
        ))}
      </div>
    </section>
  );
}

function DailyUsers({ data, locale, t }: Text & { data: MetricsUsersResponse }) {
  const [focus, setFocus] = React.useState<number | null>(null);
  const peak = Math.max(0, ...data.daily.flatMap((d) => [d.activeUsers, d.newUsers]));
  const series = [["activeUsers", "bg-sky-600"], ["newUsers", "bg-amber-500"]] as const;
  const bars = data.daily.map((day) => ({
    ...day,
    detail: [day.date, ...series.map(([key]) => t(`metrics.users.${key}`) + " " + formatNumber(day[key], locale))].join(" · "),
  }));
  return (
    <section className={section} aria-labelledby="daily-users">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 id="daily-users" className={usageHeading}>{t("metrics.users.daily")}</h3>
        <span className="text-xs text-slate-600">{t("metrics.users.active", { n: formatNumber(data.activeUsers, locale) })}</span>
      </div>
      <div className="grid min-w-0 gap-2 rounded-xl border bg-card p-3 text-xs tabular-nums text-slate-600">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <span className="mr-auto">{formatNumber(peak, locale)}</span>
          {series.map(([key, color]) => <span key={key} className="inline-flex items-center gap-1.5">
            <span className={`size-2 rounded-sm ${color}`} />{t(`metrics.users.${key}`)}
          </span>)}
        </div>
        <div className="flex h-36 min-w-0 gap-px border-y sm:gap-1" onMouseLeave={() => setFocus(null)}>
          {bars.map((day, i) => (
            <div key={day.date} role="img" aria-label={day.detail} tabIndex={0}
              onMouseEnter={() => setFocus(i)} onPointerDown={() => setFocus(i)} onFocus={() => setFocus(i)} onBlur={() => setFocus(null)}
              className="flex min-w-0 flex-1 items-end justify-center gap-px focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
              {series.map(([key, color]) => (
                <span key={key} className={`min-w-0 max-w-6 flex-1 ${color}`}
                  style={{ height: day[key] ? `max(1px, ${day[key] / peak * 100}%)` : 0 }} />
              ))}
            </div>
          ))}
        </div>
        <div aria-hidden className="flex justify-between text-[11px]">
          {bars.map((bar, i) => (i === 0 || i === Math.floor(bars.length / 2) || i === bars.length - 1)
            && <span key={bar.date}>{bucketLabel(bar.date, false)}</span>)}
        </div>
        <p>{focus == null ? t("metrics.users.chartHint") : bars[focus]?.detail}</p>
      </div>
      {data.unknownCallers > 0 && <p className="text-xs text-slate-600">
        {t("metrics.users.unknown", { n: formatNumber(data.unknownCallers, locale) })}
      </p>}
    </section>
  );
}

function detail(group: keyof Lists, person: MetricsUser, now: number, locale: string, t: Translate) {
  const days = person.lastSuccessAt == null ? null : Math.floor((now - person.lastSuccessAt) / 86_400);
  if (group === "gone" && days != null) {
    return t("metrics.users.lastUsed", {
      ago: new Intl.RelativeTimeFormat(locale).format(-days, "day"), n: formatNumber(person.successCount, locale),
    });
  }
  const reason = person.lastFailure;
  if (!reason) return null;
  const failure = reason === "noRecord" || reason === "cancelled" || reason === "interrupted" || reason === "pending"
    ? t(`metrics.users.${reason}`)
    : t("metrics.users.failures", {
      n: formatNumber(person.failedCount, locale), reason: t(`account.providerUsage.reason.${reason}`),
    });
  if (days == null) return failure;
  return <>{failure}<p>{t("metrics.users.lastSuccess", { days: formatNumber(days, locale) })}</p></>;
}

function People({ lists, now, locale, t }: Text & { lists: Lists; now: number }) {
  const [selected, select] = React.useState<keyof Lists | null>(null);
  const [limit, setLimit] = React.useState(10);
  const group = selected ?? groups.find((key) => lists[key].total > 0) ?? groups[0];
  const { total, items } = lists[group];
  const title = t("metrics.users.people");
  return (
    <section aria-labelledby="user-lists" className={section}>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 id="user-lists" className={usageHeading}>{title}</h3>
        <UsageChips options={groups} value={group} label={title} onChange={(next) => { select(next); setLimit(10); }}
          text={(key) => t(`metrics.users.${key}`) + " " + formatNumber(lists[key].total, locale)} />
      </div>
      <p className="text-xs leading-5 text-slate-600">{t(`metrics.users.${group}Hint`)}</p>
      {items.length === 0 ? (
        <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">{t("metrics.users.empty")}</p>
      ) : (
        <ul className="min-w-0 divide-y divide-slate-200">
          {items.slice(0, limit).map((person) => (
            <li key={person.email} className="grid min-w-0 gap-1 py-3 text-xs leading-5 text-slate-600 md:grid-cols-3 md:items-center md:gap-4">
              <div className="min-w-0">
                <span className="select-text text-sm font-medium text-slate-900 [overflow-wrap:anywhere]">{person.email}</span>
                {person.spent && <span className="ml-2 inline-block text-emerald-700">{t("metrics.users.paid")}</span>}
              </div>
              <div className="tabular-nums">
                <p>{t("metrics.users.joined", { time: formatDateTime(person.registeredAt * 1000, locale) })}</p>
                <p>{t("metrics.users.login", { time: person.lastLoginAt == null ? "—" : formatDateTime(person.lastLoginAt * 1000, locale) })}</p>
              </div>
              <div className="text-slate-700">{detail(group, person, now, locale, t)}</div>
            </li>
          ))}
        </ul>
      )}
      {limit < items.length && <Button variant="outline" className="h-9 justify-self-start" onPress={() => setLimit(limit + 10)}>
        {t("account.usage.more")}
      </Button>}
      {total > items.length && <p className="text-xs text-slate-600">{t("metrics.users.omitted", { n: formatNumber(total - items.length, locale) })}</p>}
    </section>
  );
}
