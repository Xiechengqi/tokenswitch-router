import * as format from "../../lib/utils";
import type { DiskUsage, LlmServiceWindow, MetricEvent, MetricsSnapshot, UsageCoverage } from "@/lib/types";

export type MetricTone = "default" | "warning" | "critical";

export type ChartSeries = {
  label: string;
  color: string;
  values: Array<number | null | undefined>;
};

/**
 * Derives the base "is the pipeline healthy" state for charts from the
 * snapshot. The chart itself decides no-data vs no-traffic from the series;
 * this only covers states that the series alone cannot express: loading,
 * collection disabled, and a collector that appears to have stopped.
 */
export function pipelineState(
  snapshot: MetricsSnapshot | null,
  loading: boolean,
): "loading" | "disabled" | "stale" | "ready" {
  if (loading && !snapshot) return "loading";
  if (snapshot && snapshot.enabled === false) return "disabled";
  if (!snapshot?.lastPersistedAt) return "stale";
  {
    const ageSecs = snapshot.sampledAt - snapshot.lastPersistedAt;
    const interval = Math.max(snapshot.sampleIntervalSecs || 5, 1);
    if (ageSecs > Math.max(interval * 6, 60)) return "stale";
  }
  return "ready";
}

export function memoryPercent(host?: MetricsSnapshot["host"]) {
  if (!host?.memoryTotalBytes || host.memoryUsedBytes == null) return undefined;
  return (host.memoryUsedBytes * 100) / host.memoryTotalBytes;
}

export function diskPercent(disk?: DiskUsage) {
  if (!disk?.totalBytes) return undefined;
  return (disk.usedBytes * 100) / disk.totalBytes;
}

export function toneFor(value: unknown, warning: number, critical: number): MetricTone {
  const n = Number(value);
  if (!Number.isFinite(n)) return "default";
  if (n >= critical) return "critical";
  if (n >= warning) return "warning";
  return "default";
}

// Preserve missing data and values below display precision on this dashboard.
export function compactTokens(value: unknown) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "—";
  return value > 0 && value < 0.1 ? "<0.1" : format.compactTokens(value);
}

export function formatNumber(value: unknown) {
  return Number.isFinite(value) ? format.formatNumber(value) : "—";
}

export function formatShareFailures(service: Pick<LlmServiceWindow, "failed" | "succeeded"> | undefined, locale: string) {
  if (!service) return "—";
  const { failed, succeeded } = service;
  if (!Number.isFinite(failed) || !Number.isFinite(succeeded)) return "—";
  if (failed === 0) return "0";
  return `${format.formatNumber(failed, locale)} / ${format.formatNumber(failed + succeeded, locale)}`;
}

export function metricsRefreshMs(tab: string, range: string, live = false) {
  if (tab === "users") return 60_000;
  if (live || (tab !== "llm" && tab !== "overview")) return 5_000;
  return range === "7d" ? 60_000 : range === "24h" ? 30_000 : 5_000;
}

export type MetricsReading<T> = {
  scope: string;
  data: T | null;
  at: number | null;
  failed: boolean;
};

export function refreshReading<T>(
  previous: MetricsReading<T> | null,
  scope: string,
  next: { data: T; at: number } | null,
): MetricsReading<T> {
  if (next) return { scope, ...next, failed: false };
  if (previous?.scope === scope) return { ...previous, failed: true };
  return { scope, data: null, at: null, failed: true };
}

export function chartShowsDate(range = "") {
  return range.endsWith("d") || (range.endsWith("h") && Number.parseInt(range, 10) >= 24);
}

export function formatChartTime(timestamp: number, locale: string, range?: string, hover = false) {
  const date = new Date(timestamp * 1000);
  const time = date.toLocaleTimeString(locale, hover ? undefined : { hour: "2-digit", minute: "2-digit" });
  return chartShowsDate(range) ? `${date.getMonth() + 1}/${date.getDate()} ${time}` : time;
}

export function fixed(value: unknown) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "—";
  return value > 0 && value < 0.1 ? "<0.1" : format.fixed(value);
}

export function percent(value: unknown) {
  return Number.isFinite(value) ? fixed(value) + "%" : "—";
}

export function coverageTotal(usage: UsageCoverage) {
  return usage.confirmed + usage.estimated + usage.pending + usage.missing + usage.unknown;
}

export function polylineSegments(
  values: Array<number | null | undefined>,
  width: number,
  height: number,
  max: number,
) {
  const segments: string[] = [];
  let current: string[] = [];
  values.forEach((value, index) => {
    if (!Number.isFinite(value)) {
      if (current.length > 0) segments.push(current.join(" "));
      current = [];
      return;
    }
    const numeric = Number(value);
    const x = (index / Math.max(values.length - 1, 1)) * width;
    const y = height - (Math.max(0, numeric) / max) * height;
    current.push(`${x},${Math.max(0, Math.min(height, y))}`);
  });
  if (current.length > 0) segments.push(current.join(" "));
  return segments;
}

// A gap or a restart breaks the baseline even if the new counter is larger.
export function deltaSeries(
  values: Array<number | null> | undefined,
  processes?: Array<string | null | undefined>,
): Array<number | null> {
  return (values ?? []).map((value, i, all) => {
    const prev = all[i - 1];
    if (value == null || prev == null || value < prev || processes?.[i] !== processes?.[i - 1]) return null;
    return value - prev;
  });
}

export function eventKey(event: MetricEvent) {
  return String(event.details?.transitionId ?? event.id ??
    JSON.stringify([event.details?.incidentId, event.details?.entityId, event.timestamp, event.kind, event.severity, event.message]));
}

export function mergeMetricEvents(live: MetricEvent[] | undefined, persisted: MetricEvent[]) {
  const rows = new Map(persisted.map((event) => [eventKey(event), event]));
  for (const event of live ?? []) {
    const id = event.details?.incidentId;
    if (id && persisted.some((row) => row.details?.incidentId === id && row.timestamp === event.timestamp)) continue;
    rows.set(eventKey(event), event);
  }
  return [...rows.values()].sort((a, b) => b.timestamp - a.timestamp);
}
