"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { choiceTabClass, SectionHeading } from "@/components/settings/agent-detection-shared";
import {
  getModerationOverview,
  getModerationRuntime,
  listModerationCategories,
  type EventFilter,
  type ModerationOverview,
  type ModerationRuntime,
} from "@/lib/request-moderation-api";
import { formatDateTime } from "@/lib/utils";

const missing = ["no_text", "empty_body", "unknown_shape", "unparsed_body", "unparsed_multipart"] as const;
const metrics = [
  "full",
  "partial",
  "has_images",
  "images_checked",
  "has_files",
  "files_checked",
  ...missing,
  "truncated",
  "skipped",
  "guard_attempt",
  "guard_calls",
  "guard_cached",
  "guard_joined",
  "guard_degraded",
] as const;
const failureKinds = ["busy", "breaker_open", "timeout", "http", "transport", "format"] as const;
const buckets = [100, 250, 500, 1000, 2000, 5000, 10000];
const percent = (n: number, total: number) => (total ? `${((100 * n) / total).toFixed(1)}%` : "—");

function percentile(totals: Record<string, number>) {
  const count = buckets.reduce((sum, b) => sum + (totals[`us${b}`] || 0), totals.over10000 || 0);
  if (!count) return "—";
  let left = Math.ceil(count * 0.95);
  for (const b of buckets) {
    left -= totals[`us${b}`] || 0;
    if (left <= 0) return `≤ ${b / 1000} ms`;
  }
  return "> 10 ms";
}

function Summary({ rows }: { rows: [string, React.ReactNode][] }) {
  return (
    <dl className="grid min-w-0 grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3 lg:grid-cols-4">
      {rows.map(([label, value]) => (
        <div key={label} className="min-w-0">
          <dt className="text-xs text-slate-600">{label}</dt>
          <dd className="mt-1 break-words text-sm font-semibold tabular-nums text-slate-900">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

function Runtime({ data }: { data: ModerationRuntime }) {
  const { t, locale } = useLocaleText();
  const { queue, metrics } = data;
  const time = (ms: number | null) => (ms ? formatDateTime(ms, locale) : "—");
  return (
    <>
      <Alert status={data.degraded || data.evidenceBacklog || queue.dropped || metrics.eventWriteFailures ? "warning" : "success"}>
        {t(data.degraded || data.evidenceBacklog || queue.dropped || metrics.eventWriteFailures ? "moderation.review.degraded" : "moderation.review.health")}
        {data.reloadError ? ` · ${data.reloadError}` : null}
      </Alert>
      <Summary
        rows={[
          [t("moderation.review.versions"), `${data.activeVersion} / ${data.storedVersion}`],
          [t("moderation.review.reload"), time(data.lastReloadAt)],
          [t("moderation.review.backlog"), data.evidenceBacklog],
          [t("moderation.review.oldest"), time(data.oldestExpiredMs)],
          [t("moderation.review.queue"), `${queue.blocks} / ${queue.observations}`],
          [t("moderation.review.dropped"), queue.dropped],
          [t("moderation.review.retries"), queue.retries],
          [t("moderation.review.wait"), `${queue.lastWaitMs} ms`],
          [t("moderation.review.writeFailures"), metrics.eventWriteFailures],
          [t("moderation.review.capped"), metrics.eventsCapped],
        ]}
      />
      <SectionHeading>{t("settings.requestModeration.metrics.guardFailures")}</SectionHeading>
      <Summary rows={failureKinds.map((k) => [t(`settings.requestModeration.failure.${k}`), metrics.guardFailures[k] ?? 0])} />
      <p className="text-xs text-slate-600">{t("moderation.review.runtimeHelp")}</p>
    </>
  );
}

function Activity({
  data,
  categories,
  openEvents,
}: {
  data: ModerationOverview;
  categories: Record<string, string>;
  openEvents: (filter: EventFilter) => void;
}) {
  const { t, locale } = useLocaleText();
  const { totals, trend } = data;
  const sum = (index: number) => trend.reduce((n, row) => n + row[index], 0);
  const checked = sum(0);
  const inputs = checked + missing.reduce((n, key) => n + (totals[key] || 0), 0);
  const attempts = totals.guard_attempt || 0;
  const maximum = Math.max(1, ...trend.flat());
  const labels = [t("moderation.review.checked"), t("moderation.review.blocks"), t("moderation.review.counted")];
  const colors = ["bg-slate-400", "bg-orange-500", "bg-sky-600"];
  const date = (i: number) => new Date(data.since + i * 86400000).toLocaleDateString(locale, { month: "numeric", day: "numeric", timeZone: "UTC" });
  const breakdown = (title: string, groups: Record<string, number>, label: (key: string) => string, filter: (key: string) => EventFilter) => (
    <section className="grid content-start gap-2">
      <SectionHeading>{title}</SectionHeading>
      {Object.entries(groups).length === 0 ? <p className="text-xs text-slate-500">{t("moderation.review.empty")}</p> : null}
      {Object.entries(groups)
        .sort((a, b) => b[1] - a[1])
        .map(([key, value]) => (
          <button
            key={key}
            type="button"
            className="flex min-w-0 justify-between gap-2 rounded-md border border-input px-3 py-2 text-left text-sm text-slate-700 hover:bg-slate-50 focus-visible:outline-offset-[-2px]"
            onClick={() => openEvents({ fromMs: data.since, status: "blocked", ...filter(key) })}
          >
            <span className="truncate">{label(key)}</span>
            <span className="font-semibold tabular-nums">{value}</span>
          </button>
        ))}
    </section>
  );
  return (
    <>
      <Summary
        rows={[
          ...labels.map((label, i): [string, number] => [label, sum(i)]),
          [t("moderation.review.revoked"), data.revoked],
          [t("moderation.review.coverage"), percent(totals.full || 0, inputs)],
          [t("moderation.review.availability"), percent(attempts - (totals.guard_degraded || 0), attempts)],
          [t("moderation.review.latency"), percentile(totals)],
        ]}
      />
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="outline" onPress={() => openEvents({ status: "pending" })}>
          {t("moderation.review.pending")} · {data.pendingCounts}
        </Button>
        <Button size="sm" variant="outline" onPress={() => openEvents({ status: "appeal_pending" })}>
          {t("operations.requestModeration.events.pendingAppeals")} · {data.pendingAppeals}
        </Button>
      </div>
      <section className="grid gap-2 border-t border-slate-200 pt-4">
        <SectionHeading>{t("moderation.review.trend")}</SectionHeading>
        <div className="flex flex-wrap gap-3 text-xs text-slate-600">
          {labels.map((label, i) => (
            <span key={label} className="inline-flex items-center gap-1">
              <span className={`size-2 rounded-sm ${colors[i]}`} />
              {label}
            </span>
          ))}
        </div>
        <div className="flex min-h-32 min-w-0 gap-1 overflow-x-auto">
          {trend.map((day, i) => (
            <button
              key={i}
              type="button"
              className="flex min-w-10 flex-1 flex-col justify-end gap-1 rounded text-xs text-slate-600 hover:bg-slate-50 focus-visible:outline-offset-[-2px]"
              title={labels.map((label, j) => `${label} ${day[j]}`).join(" · ")}
              aria-label={`${date(i)} · ${day.join(" / ")}`}
              onClick={() => openEvents({ fromMs: data.since + i * 86400000, toMs: data.since + (i + 1) * 86400000 })}
            >
              <span className="flex h-24 w-full items-end justify-center gap-0.5 border-b border-slate-300">
                {day.map((value, j) => (
                  <span key={j} className={`w-2 rounded-t-sm ${colors[j]}`} style={{ height: value ? `${Math.max(2, (100 * value) / maximum)}%` : 0 }} />
                ))}
              </span>
              <span className="w-full">{date(i)}</span>
            </button>
          ))}
        </div>
        <p className="text-xs text-slate-600">{t("moderation.review.window")}</p>
      </section>
      <div className="grid gap-4 sm:grid-cols-2">
        {breakdown(
          t("moderation.review.categories"),
          data.categories,
          (k) => categories[k] ?? k,
          (k) => ({ category: k }),
        )}
        {breakdown(
          t("moderation.review.sources"),
          data.sources,
          (k) => (k === "model" ? t("moderation.review.reason.model") : t("moderation.review.reason.strict")),
          (k) => ({ source: k as EventFilter["source"] }),
        )}
      </div>
      <SectionHeading>{t("moderation.review.coverageDetail")}</SectionHeading>
      <Summary rows={metrics.map((key) => [t(`moderation.review.${key}`), totals[key] || 0])} />
      {totals.guard_degraded ? <Summary rows={failureKinds.map((k) => [t(`settings.requestModeration.failure.${k}`), totals[k] ?? 0])} /> : null}
      <p className="text-xs text-slate-600">{t("moderation.review.scopeHelp")}</p>
      {Object.keys(data.dimensions).length ? (
        <div className="min-w-0 overflow-x-auto">
          <table className="w-full text-right text-xs tabular-nums text-slate-700">
            <thead>
              <tr className="border-b border-slate-300">
                <th className="py-2 text-left">{t("moderation.review.dimensions")}</th>
                {metrics.slice(0, 8).map((k) => (
                  <th key={k} className="whitespace-nowrap px-2">
                    {t(`moderation.review.${k}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {Object.entries(data.dimensions)
                .sort()
                .map(([key, v]) => (
                  <tr key={key} className="border-b border-slate-200">
                    <td className="py-2 text-left">{key}</td>
                    {metrics.slice(0, 8).map((k) => (
                      <td key={k} className="px-2">
                        {v[k] || 0}
                      </td>
                    ))}
                  </tr>
                ))}
            </tbody>
          </table>
        </div>
      ) : null}
    </>
  );
}

export function ModerationOverviewPanel({
  runtime,
  openEvents,
  onRefresh,
}: {
  runtime: boolean;
  openEvents: (filter: EventFilter) => void;
  onRefresh: () => void;
}) {
  const { t } = useLocaleText();
  const [days, setDays] = React.useState<1 | 7 | 30>(7);
  const [refresh, setRefresh] = React.useState(0);
  const [result, setResult] = React.useState<ModerationOverview | ModerationRuntime>();
  const [names, setNames] = React.useState<Record<string, string>>({});
  const [error, setError] = React.useState("");
  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setError("");
    setResult(undefined);
    const fetchData = runtime ? getModerationRuntime(signal) : getModerationOverview(days, signal);
    void fetchData
      .then((data) => {
        if (!signal.aborted) setResult(data);
      })
      .catch((cause) => {
        if (!signal.aborted) setError(String(cause));
      });
    if (!runtime)
      void listModerationCategories()
        .then((data) => {
          if (!signal.aborted) setNames(Object.fromEntries(data.items.map((c) => [c.key, c.name])));
        })
        .catch(() => undefined);
    return () => controller.abort();
  }, [runtime, days, refresh]);
  return (
    <div className="grid min-w-0 gap-5" aria-busy={!result && !error}>
      <div className="flex items-center gap-1">
        {!runtime &&
          ([1, 7, 30] as const).map((n) => (
            <button type="button" key={n} className={choiceTabClass(n === days)} aria-pressed={days === n} onClick={() => setDays(n)}>
              {n === 1 ? t("moderation.review.today") : t("moderation.review.days", { days: n })}
            </button>
          ))}
        <Button
          className="ml-auto h-9 w-9"
          variant="ghost"
          size="sm"
          isIconOnly
          aria-label={t("common.reload")}
          onPress={() => {
            setRefresh((v) => v + 1);
            onRefresh();
          }}
        >
          <RefreshCw className="size-4" />
        </Button>
      </div>
      {error ? (
        <Alert status="danger">{error}</Alert>
      ) : !result ? (
        <p className="text-sm text-slate-600">{t("common.loading")}</p>
      ) : "trend" in result ? (
        <Activity data={result} categories={names} openEvents={openEvents} />
      ) : (
        <Runtime data={result} />
      )}
    </div>
  );
}
