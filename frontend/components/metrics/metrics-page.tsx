"use client";

import {
  Activity,
  AlertTriangle,
  BrainCircuit,
  Cpu,
  Gauge,
  HardDrive,
  Loader2,
  MemoryStick,
  Network,
  RefreshCw,
  Route,
  ServerCrash,
  Shuffle,
  Timer,
  Trash2,
  Zap,
} from "lucide-react";
import { Alert, Button, Card, Switch } from "@heroui/react";
import * as React from "react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  clearMetrics,
  getAlertingOverview,
  getLlmMetricsFailover,
  getLlmMetricsRefusals,
  getLlmMetricsTop,
  getLlmMetricsUnserved,
  getLlmSnapshot,
  getMetricEvents,
  getMetricsHostInfo,
  getMetricsSeries,
  getMetricsSnapshot,
  getShareControlDeadLetters,
  requeueShareControlDeadLetter,
} from "@/lib/api";
import type { MessageKey } from "@/lib/i18n";
import type {
  HostMetricsInfo,
  AlertingOverview,
  LlmRefusalsResponse,
  LlmReliabilityResponse,
  LlmMetricsSnapshot,
  LlmTopResponse,
  LlmUnservedResponse,
  MetricEvent,
  MetricsSeriesResponse,
  MetricsSnapshot,
  ShareControlDeadLetterPage,
} from "@/lib/types";
import { formatBytes, formatDateTime, formatUptime } from "@/lib/utils";
import { metricsRefreshMs, refreshReading, type MetricsReading, formatChartTime, compactTokens, fixed, formatNumber, percent, coverageTotal, deltaSeries, diskPercent, memoryPercent, mergeMetricEvents, pipelineState, toneFor } from "./metrics-utils";
import {
  ClockHealthPanel,
  DiskUsageList,
  HostInfoPanel,
  KpiGrid,
  LiveSummaryStrip,
  MetricKpiCard,
  ProcessPanel,
  StatusChip,
} from "./metrics-cards";
import { ClockOffsetChart, type ChartState, HeldRepliesNote, ResourceTrendChart } from "./metrics-charts";
import { CountersTable, MetricEventsList, ModelSubstitutionPanel, SharePerformanceTable, TopConsumersTable } from "./metrics-tables";
import { AlertsTab, ClientsTab } from "./metrics-client-alerts";
import { MetricsUsers } from "./metrics-users";
import { RefusalsTable } from "./refusals-table";
import { UnservedTable } from "./unserved-table";
import { StoppedTasks } from "./stopped-tasks";
import { DatabaseHealth, DatabaseLockDetails, OtherRouters, PublicEntries } from "./entry-health";
import { AlertStatus, NeedsAttention } from "./incident-summary";
import { replaceCurrentSearch } from "@/lib/url-search";

type MetricsTab = "overview" | "users" | "host" | "router" | "clients" | "llm" | "alerts" | "events";

const RANGES = ["15m", "1h", "6h", "24h", "7d"];

// Mirrors the backend `default_step_label` so the header can show the bucket
// size the server will pick for a given range.
function defaultStepLabel(range: string): string {
  const map: Record<string, string> = {
    "15m": "15s",
    "1h": "30s",
    "6h": "1m",
    "24h": "5m",
    "7d": "15m",
  };
  return map[range] || "30s";
}

const TAB_LABELS: Record<MetricsTab, MessageKey> = {
  overview: "metrics.tab.overview",
  users: "metrics.tab.users",
  host: "metrics.tab.host",
  router: "metrics.tab.router",
  clients: "metrics.tab.clients",
  llm: "metrics.tab.llm",
  alerts: "metrics.tab.alerts",
  events: "metrics.tab.events",
};
const TABS = Object.keys(TAB_LABELS) as MetricsTab[];

type RangeMetrics = {
  series: MetricsSeriesResponse;
  llm?: LlmMetricsSnapshot;
  top?: LlmTopResponse;
  sharePerformance?: LlmTopResponse;
  failover?: LlmReliabilityResponse;
  unserved?: LlmUnservedResponse;
};

// The server fixes the end of a rolling window for all readers, across tabs.
async function readRange(range: string, llmOnly: boolean): Promise<RangeMetrics> {
  if (!llmOnly) return { series: await getMetricsSeries(range) };
  const [series, llm, top, sharePerformance, failover, unserved] = await Promise.all([
    getMetricsSeries(range, undefined, "llm"),
    getLlmSnapshot(range),
    getLlmMetricsTop(range, "tokens", 10),
    getLlmMetricsTop(range, "share-performance", 50),
    getLlmMetricsFailover(range, 10),
    getLlmMetricsUnserved(range),
  ]);
  return { series, llm, top, sharePerformance, failover, unserved };
}

export function MetricsPage() {
  const { session, loading, refresh: refreshAuth } = useAuth();
  const { locale, t } = useLocaleText();
  const [activeTab, setActiveTab] = React.useState<MetricsTab>("overview");
  const selectedTab = React.useRef<HTMLButtonElement>(null);
  React.useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    const tab = TABS.find((key) => key === params.get("tab"));
    if (tab) setActiveTab(tab);
    if (tab === "alerts") setFocusedIncident(params.get("incident"));
  }, []);
  const [range, setRange] = React.useState("1h");
  const [autoRefresh, setAutoRefresh] = React.useState(true);
  const usersTab = activeTab === "users";
  const [usersReload, reloadUsers] = React.useReducer((n) => n + 1, 0);
  const [snapshot, setSnapshot] = React.useState<MetricsSnapshot | null>(null);
  const [systemSeries, setSeries] = React.useState<MetricsSeriesResponse | null>(null);
  const [hostInfo, setHostInfo] = React.useState<HostMetricsInfo | null>(null);
  const [events, setEvents] = React.useState<MetricEvent[]>([]);
  const [focusedIncident, setFocusedIncident] = React.useState<string | null>(null);
  const [refusals, setRefusals] = React.useState<LlmRefusalsResponse | null>(null);
  const [alerting, setAlerting] = React.useState<AlertingOverview | null>(null);
  const [shareControl, setShareControl] = React.useState<ShareControlDeadLetterPage | null>(null);
  const [shareControlBusy, setShareControlBusy] = React.useState("");
  const [busy, setBusy] = React.useState("");
  const [error, setError] = React.useState("");
  const [clearOpen, setClearOpen] = React.useState(false);
  const [banner, setBanner] = React.useState("");

  const isAdmin = !!session?.isAdmin;
  React.useEffect(() => {
    selectedTab.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeTab, loading, isAdmin, locale]);

  function selectTab(tab: MetricsTab) {
    setActiveTab(tab);
    setFocusedIncident(null);
    replaceCurrentSearch((params) => {
      params.set("tab", tab);
      params.delete("incident");
    });
  }

  const scope = activeTab + "/" + range;
  const hasRange = activeTab === "overview" || activeTab === "llm";
  const interval = metricsRefreshMs(activeTab, range);
  const [reading, setReading] = React.useState<MetricsReading<RangeMetrics> | null>(null);
  const current = reading?.scope === scope ? reading : null;
  const series = hasRange ? current?.data?.series ?? null : systemSeries;
  const latestRange = React.useRef(0);
  const loadRange = React.useCallback(async () => {
    const request = ++latestRange.current;
    try {
      const data = await readRange(range, activeTab === "llm");
      if (request !== latestRange.current) return;
      const last = data.series.llm.at(-1);
      const at = data.llm?.windowEnd ?? (last ? last.timestamp + last.bucketSecs : Math.floor(Date.now() / 1000));
      setReading(refreshReading(null, scope, { data, at }));
    } catch (err) {
      if (request !== latestRange.current) return;
      setReading((previous) => refreshReading(previous, scope, null));
      if (/login required/i.test(String(err))) await refreshAuth().catch(() => undefined);
    }
  }, [scope, activeTab, range, refreshAuth]);

  const latestLoad = React.useRef(0);
  const serverOffset = React.useRef(0);
  const initialLoad = React.useRef<Promise<void>>(Promise.resolve());
  const panelTimes = React.useRef(new Map<string, number>());
  const unavailableText = React.useCallback((at?: number | null) => at == null
    ? t("metrics.refreshUnavailable")
    : t("metrics.refreshUnavailableAt", { time: formatChartTime(at, locale, undefined, true) }), [locale, t]);

  const load = React.useCallback(async (silent = false, liveOnly = false) => {
    const request = ++latestLoad.current;
    if (!isAdmin) return;
    if (!silent) {
      setBusy((value) => value || "load");
      setError("");
    }
    const end = Math.floor(Date.now() / 1000) + serverOffset.current + 1;
    const tasks: Promise<void>[] = [];
    const errors: string[] = [];
    let loginRequired = false;
    const panel = <T,>(label: string, result: Promise<T>, apply: (value: T) => void, empty: T) => {
      tasks.push(result.then((value) => {
        if (request !== latestLoad.current) return;
        apply(value);
        if (hasRange) panelTimes.current.set(label, Math.floor(Date.now() / 1000) + serverOffset.current);
      }).catch((err: unknown) => {
        if (request !== latestLoad.current) return;
        if (!hasRange) apply(empty);
        const message = err instanceof Error ? err.message : String(err);
        loginRequired ||= /login required/i.test(message);
        errors.push(label + " · " + (hasRange ? unavailableText(panelTimes.current.get(label)) : message));
        setError(errors.join(" / "));
      }));
    };
    panel(t("metrics.tab.overview"), getMetricsSnapshot(activeTab !== "overview"), (next: MetricsSnapshot | null) => {
      if (next) serverOffset.current = next.sampledAt - Math.floor(Date.now() / 1000);
      setSnapshot((last) => activeTab === "overview" && next?.unavailable?.includes("llm") && last?.llm
        ? { ...next, llm: last.llm } : next);
    }, null);
    if (hasRange) {
      if (!liveOnly) tasks.push(loadRange());
    } else if (activeTab !== "events" && activeTab !== "alerts") {
      const domain = activeTab === "host" ? "system" : activeTab;
      panel(t("metrics.trends"), getMetricsSeries(range, undefined, domain, end), setSeries, null);
    }
    if (activeTab === "host") panel(t("metrics.tab.host"), getMetricsHostInfo(), setHostInfo, null);
    if (activeTab === "overview" || activeTab === "events") {
      panel(t("metrics.tab.events"), getMetricEvents(100), setEvents, []);
    }
    if (activeTab === "llm") {
      panel(t("metrics.refusals.title"), getLlmMetricsRefusals(range, end), setRefusals, null);
    }
    if (activeTab === "alerts") panel(t("metrics.tab.alerts"), getAlertingOverview(200, focusedIncident), setAlerting, null);
    if (activeTab === "router") panel("Share", getShareControlDeadLetters(), setShareControl, null);
    await Promise.all(tasks);
    if (request !== latestLoad.current) return;
    setBusy((value) => value === "load" ? "" : value);
    setError(errors.join(" / "));
    if (loginRequired) await refreshAuth().catch(() => undefined);
  }, [isAdmin, range, activeTab, refreshAuth, focusedIncident, t, hasRange, loadRange, unavailableText]);

  const requeueShareControl = React.useCallback(async (operationId: string) => {
    if (shareControlBusy) return;
    setShareControlBusy(operationId);
    try {
      await requeueShareControlDeadLetter(operationId);
      setShareControl(await getShareControlDeadLetters());
      setBanner(t("metrics.shareControl.requeued"));
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setShareControlBusy("");
    }
  }, [shareControlBusy, t]);

  const loadMoreShareControl = React.useCallback(async () => {
    if (!shareControl?.nextCursor || shareControlBusy) return;
    setShareControlBusy("load-more");
    try {
      const page = await getShareControlDeadLetters(shareControl.nextCursor);
      setShareControl((current) => current ? {
        operations: [...current.operations, ...page.operations.filter((operation) => !current.operations.some((item) => item.id === operation.id))],
        summary: page.summary,
        nextCursor: page.nextCursor,
      } : page);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setShareControlBusy("");
    }
  }, [shareControl, shareControlBusy]);

  React.useEffect(() => {
    setSeries(null);
    setReading(null);
    setRefusals(null);
    panelTimes.current.clear();
    if (usersTab) {
      setBusy("");
      setError("");
      return;
    }
    initialLoad.current = load().catch(console.error);
    return () => { ++latestLoad.current; ++latestRange.current; };
  }, [load, usersTab]);

  React.useEffect(() => {
    if (!autoRefresh || !isAdmin || activeTab === "users") return;
    let cancelled = false;
    const schedule = (refresh: () => Promise<void>, delay: number, waitForRange: boolean) => {
      let timer = 0;
      const scheduleNext = () => {
        if (!cancelled) timer = window.setTimeout(async () => {
          await refresh().catch(console.error);
          scheduleNext();
        }, delay);
      };
      // A range's cache lifetime starts when its scan finishes.
      if (waitForRange) void initialLoad.current.then(scheduleNext);
      else scheduleNext();
      return () => window.clearTimeout(timer);
    };
    const overview = activeTab === "overview";
    const stop = schedule(() => load(true, overview), metricsRefreshMs(activeTab, range, overview), activeTab === "llm");
    const stopRange = overview ? schedule(loadRange, interval, true) : undefined;
    return () => {
      cancelled = true;
      stop();
      stopRange?.();
    };
  }, [autoRefresh, isAdmin, activeTab, range, load, loadRange, interval]);

  React.useEffect(() => {
    if (!banner) return;
    const id = window.setTimeout(() => setBanner(""), 5000);
    return () => window.clearTimeout(id);
  }, [banner]);

  if (loading) {
    return (
      <main className="mx-auto w-[calc(100%-2rem)] max-w-7xl py-12 text-muted-foreground">
        {t("common.loadingSession")}
      </main>
    );
  }

  if (!isAdmin) {
    return (
      <main className="settings-surface mx-auto grid w-[calc(100%-2rem)] max-w-4xl gap-5 py-12 text-foreground">
        <div>
          <div className="section-label">{t("metrics.title")}</div>
          <h1 className="mt-4 font-display text-4xl">{t("settings.adminRequired")}</h1>
          <p className="mt-3 text-muted-foreground">{t("settings.adminRequiredDesc")}</p>
        </div>
      </main>
    );
  }

  const lastSample = snapshot?.lastPersistedAt
    ? formatDateTime(snapshot.lastPersistedAt * 1000, locale)
    : "--";
  const showSkeleton = !snapshot && !series && busy === "load";
  const alertEvents = mergeMetricEvents(snapshot?.alerts, events);
  const pipeline = pipelineState(snapshot, busy === "load");
  const rangeError = current?.failed && unavailableText(current.at);
  const unavailable = error || rangeError;
  const headerStatus = !snapshot ? (unavailable && busy !== "load" ? "unavailable" : "loading") : unavailable && snapshot.status === "healthy" ? "unavailable" : snapshot.status;
  const chartState = series && pipeline !== "disabled" ? "ready" : pipeline;
  const sourceLabels: Record<string, string> = {
    host: t("metrics.tab.host"), clients: "Client", incidents: t("metrics.tab.alerts"), llm: "LLM",
    projection: t("metrics.projection"), history: t("metrics.trends"), clientHistory: "Client " + t("metrics.trends"),
  };

  return (
    <main className="settings-surface mx-auto grid w-[calc(100%-2rem)] max-w-7xl grid-cols-1 gap-3 pb-10 text-foreground sm:gap-5">
      <section className="flex min-w-0 flex-wrap items-start justify-between gap-2 sm:gap-4">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            {!usersTab && <AlertStatus status={headerStatus} snapshot={snapshot} t={t}>
              <StatusChip status={headerStatus} />
            </AlertStatus>}
            <h1 className="font-display text-3xl">{t("metrics.title")}</h1>
            {usersTab ? null : chartState === "disabled" ? (
              <span className="rounded-full border border-amber-300 bg-amber-50 px-2.5 py-0.5 text-xs text-amber-700">
                {t("metrics.chart.disabled")}
              </span>
            ) : pipeline === "stale" ? (
              <span className="rounded-full border border-amber-300 bg-amber-50 px-2.5 py-0.5 text-xs text-amber-700">
                {t("metrics.chart.stale")}
              </span>
            ) : null}
          </div>
          {!usersTab && <>
            <p className={`mt-2 text-sm text-muted-foreground ${activeTab === "alerts" ? "max-sm:hidden" : ""}`}>{t("metrics.subtitle")}</p>
            <p className="mt-1 text-xs text-muted-foreground">
              {t("metrics.lastSample")} · {lastSample}
              <span className="ml-2 font-mono text-[11px] uppercase text-muted-foreground">
                {range} · {defaultStepLabel(range)}
              </span>
            </p>
          </>}
        </div>
        <div className="flex min-w-0 flex-wrap items-center justify-end gap-2">
          {!usersTab && <div className="flex max-w-full flex-wrap rounded-xl border bg-card p-1">
            {RANGES.map((item) => (
              <button
                key={item}
                onClick={() => setRange(item)}
                className={`h-9 rounded-lg px-3 text-xs transition-colors focus-visible:outline-offset-[-2px] ${range === item ? "bg-sky-100 font-semibold text-sky-800" : "text-muted-foreground hover:text-foreground"}`}
              >
                {item}
              </button>
            ))}
          </div>}
          {autoRefresh && interval > 5_000 ? (
            <span className="text-xs text-muted-foreground">
              {t(interval === 60_000 ? "metrics.refreshMinute" : "metrics.refreshThirtySeconds")}
            </span>
          ) : null}
          <div className="flex h-9 items-center gap-2 rounded-xl border bg-card px-3 text-xs text-muted-foreground">
            <Switch aria-label={t("metrics.autoRefresh")} isSelected={autoRefresh} onChange={setAutoRefresh}>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch>
            {t("metrics.autoRefresh")}
          </div>
          <Button variant="outline" className="h-9" onClick={() => usersTab ? reloadUsers() : load()} isDisabled={!!busy}>
            {busy === "load" ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
            {t("common.reload")}
          </Button>
          {!usersTab && <Button variant="ghost" className="h-9 !text-red-600 hover:!bg-red-50" onClick={() => setClearOpen(true)} isDisabled={!!busy}>
            <Trash2 className="h-4 w-4" />
            {t("metrics.clear")}
          </Button>}
        </div>
      </section>

      {!usersTab && snapshot?.unavailable?.length ? (
        <Alert status="warning">
          {t("metrics.sourcesUnavailable")} · {snapshot.unavailable.map((key) => sourceLabels[key] ?? key).join(", ")}
          {activeTab === "overview" && snapshot.unavailable.includes("llm") ? " · " + unavailableText(snapshot.llm?.windowEnd) : null}
        </Alert>
      ) : null}
      {rangeError ? <Alert status="warning">{rangeError}</Alert> : null}
      {error ? <Alert status="danger" className="!text-slate-900">{error}</Alert> : null}
      {banner ? <Alert status="success" className="!text-slate-900">{banner}</Alert> : null}

      <nav className="flex min-w-0 gap-1 overflow-x-auto rounded-xl border bg-card p-1">
        {TABS.map((tab) => (
          <button
            key={tab}
            ref={activeTab === tab ? selectedTab : undefined}
            aria-current={activeTab === tab ? "page" : undefined}
            onClick={() => selectTab(tab)}
            className={`h-9 shrink-0 rounded-lg px-4 text-sm transition-colors focus-visible:outline-offset-[-2px] ${activeTab === tab ? "bg-sky-100 font-semibold text-sky-800" : "text-muted-foreground hover:text-foreground"}`}
          >
            {t(TAB_LABELS[tab])}
          </button>
        ))}
      </nav>

      {usersTab ? (
        <MetricsUsers autoRefresh={autoRefresh} reload={usersReload} />
      ) : showSkeleton ? (
        <MetricsSkeleton />
      ) : (
        <>
          {activeTab === "overview" ? <OverviewTab snapshot={snapshot} series={series} events={alertEvents} state={chartState} /> : null}
          {activeTab === "host" ? <HostTab snapshot={snapshot} series={series} hostInfo={hostInfo} state={chartState} /> : null}
          {activeTab === "router" ? <RouterTab snapshot={snapshot} series={series} state={chartState} shareControl={shareControl} shareControlBusy={shareControlBusy} onRequeueShareControl={requeueShareControl} onLoadMoreShareControl={loadMoreShareControl} /> : null}
          {activeTab === "clients" ? <ClientsTab clients={snapshot?.clients} series={series} state={chartState} /> : null}
          {activeTab === "llm" ? <LlmTab snapshot={snapshot} llm={current?.data?.llm ?? null} series={series} top={current?.data?.top ?? null} failover={current?.data?.failover ?? null} refusals={refusals} sharePerformance={current?.data?.sharePerformance ?? null} unserved={current?.data?.unserved ?? null} state={chartState} /> : null}
          {activeTab === "alerts" ? <AlertsTab focusedId={focusedIncident} overview={alerting} onReload={() => load(true)} /> : null}
          {activeTab === "events" ? <EventsTab events={alertEvents} /> : null}
        </>
      )}

      <ConfirmAlertDialog
        open={clearOpen}
        title={t("metrics.clearTitle")}
        description={t("metrics.clearDesc")}
        confirmLabel={t("metrics.clear")}
        cancelLabel={t("common.cancel")}
        tone="danger"
        busy={busy === "clear"}
        onOpenChange={setClearOpen}
        onConfirm={async () => {
          setBusy("clear");
          setError("");
          try {
            await clearMetrics();
            panelTimes.current.clear();
            setReading(null);
            setSnapshot(null);
            setSeries(null);
            setRefusals(null);
            setEvents([]);
            setClearOpen(false);
            setBanner(t("metrics.cleared"));
            await load();
          } catch (err) {
            setError(err instanceof Error ? err.message : String(err));
          } finally {
            setBusy("");
          }
        }}
      />
    </main>
  );
}

function MetricsSkeleton() {
  return (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
      {Array.from({ length: 8 }).map((_, index) => (
        <Card key={index} className="rounded-xl">
          <Card.Content className="p-5">
            <div className="h-4 w-20 animate-pulse rounded bg-muted" />
            <div className="mt-3 h-7 w-24 animate-pulse rounded bg-muted" />
            <div className="mt-2 h-3 w-16 animate-pulse rounded bg-muted" />
          </Card.Content>
        </Card>
      ))}
    </div>
  );
}

function OverviewTab({
  snapshot,
  series,
  events,
  state,
}: {
  snapshot: MetricsSnapshot | null;
  series: MetricsSeriesResponse | null;
  events: MetricEvent[];
  state: ChartState;
}) {
  const { t, locale } = useLocaleText();
  const host = snapshot?.host;
  const router = snapshot?.router;
  const llm = snapshot?.llm;
  const disk = host?.disks.slice().sort((a, b) => (diskPercent(b) ?? 0) - (diskPercent(a) ?? 0))[0];
  const hostPts = series?.host || [];
  const routerPts = series?.router || [];
  const llmPts = series?.llm || [];
  return (
    <div className="grid min-w-0 animate-fade-in-up grid-cols-1 gap-5">
      <NeedsAttention snapshot={snapshot} locale={locale} t={t} />
      <LiveSummaryStrip snapshot={snapshot} />
      <KpiGrid>
        <MetricKpiCard
          label={t("metrics.kpi.fdUsage")}
          value={percent(host?.process.fdUsagePercent)}
          detail={t("metrics.detail.open", {
            used: formatNumber(host?.process.openFds),
            total: formatNumber(host?.process.maxFds),
          })}
          icon={<Gauge />}
          tone={toneFor(host?.process.fdUsagePercent, 70, 85)}
          spark={hostPts.map((p) => p.fdUsagePercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.cpu")}
          value={percent(host?.cpuPercent)}
          detail={t("metrics.detail.load", { value: fixed(host?.load1) })}
          icon={<Cpu />}
          tone={toneFor(host?.cpuPercent, 75, 90)}
          spark={hostPts.map((p) => p.cpuPercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.memory")}
          value={percent(memoryPercent(host))}
          detail={`${formatBytes(host?.memoryUsedBytes)} / ${formatBytes(host?.memoryTotalBytes)}`}
          icon={<MemoryStick />}
          tone={toneFor(memoryPercent(host), 80, 92)}
          spark={hostPts.map((p) => p.memoryUsagePercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.disk")}
          value={percent(diskPercent(disk))}
          detail={`${formatBytes(disk?.usedBytes)} / ${formatBytes(disk?.totalBytes)}`}
          icon={<HardDrive />}
          tone={toneFor(diskPercent(disk), 80, 90)}
          spark={hostPts.map((p) => p.diskUsagePercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.activeRoutes")}
          value={formatNumber(router?.activeRoutes)}
          detail={t("metrics.detail.pending", { count: formatNumber(router?.pendingRoutes) })}
          icon={<Route />}
          spark={routerPts.map((p) => p.activeRoutes)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.forwardListeners")}
          value={formatNumber(router?.sshForwardListeners)}
          detail={t("metrics.detail.sshSessions", { count: formatNumber(router?.sshActiveSessions) })}
          icon={<Activity />}
          tone={(router?.sshForwardListeners || 0) > (router?.activeRoutes || 0) + 2 ? "critical" : "default"}
          spark={routerPts.map((p) => p.forwardListeners)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.proxyErrors")}
          value={formatNumber(router?.proxyUpstreamErrorsTotal)}
          detail={t("metrics.detail.inflight", { count: formatNumber(router?.proxyInflight) })}
          icon={<ServerCrash />}
          tone={(router?.proxyUpstreamErrorsTotal || 0) > 0 ? "warning" : "default"}
          spark={deltaSeries(routerPts.map((p) => p.proxyUpstreamErrorsTotal), routerPts.map((p) => p.processId))}
        />
        <MetricKpiCard
          label={t("metrics.kpi.llmRpmTpm")}
          value={`${fixed(llm?.rpm)} / ${compactTokens(llm?.tpm)}`}
          detail={t("metrics.live.last5m") + " · " + t("metrics.coverage") + " " + (llm?.usage && coverageTotal(llm.usage)
            ? percent(llm.usage.confirmed * 100 / coverageTotal(llm.usage)) : "—")}
          icon={<BrainCircuit />}
          tone={serviceRateTone(llm?.service)}
          spark={llmPts.map((p) => p.rpm)}
        />
      </KpiGrid>
      <div className="grid gap-5 xl:grid-cols-[2fr_1fr]">
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.systemRisk")}
          state={state}
          unit="%"
          series={[
            { label: "FD", color: "#EF4444", values: series?.host.map((p) => p.fdUsagePercent) || [] },
            { label: "CPU", color: "#6366F1", values: series?.host.map((p) => p.cpuPercent) || [] },
            { label: "Memory", color: "#10B981", values: series?.host.map((p) => p.memoryUsagePercent) || [] },
            { label: "Disk", color: "#F59E0B", values: series?.host.map((p) => p.diskUsagePercent) || [] },
          ]}
          timestamps={series?.host.map((p) => p.timestamp) || []}
        />
        <MetricEventsList events={events.slice(0, 6)} />
      </div>
    </div>
  );
}

function HostTab({
  snapshot,
  series,
  hostInfo,
  state,
}: {
  snapshot: MetricsSnapshot | null;
  series: MetricsSeriesResponse | null;
  hostInfo: HostMetricsInfo | null;
  state: ChartState;
}) {
  const { t } = useLocaleText();
  const host = snapshot?.host;
  const hostPts = series?.host || [];
  const clockPts = series?.clock || [];
  const clockChartState = snapshot?.clock?.enabled === false ? "disabled" : state;
  return (
    <div className="grid animate-fade-in-up gap-5">
      <KpiGrid>
        <MetricKpiCard
          label={t("metrics.kpi.uptime")}
          value={formatUptime(host?.uptimeSecs)}
          detail={t("metrics.detail.hostUptime")}
          icon={<Activity />}
        />
        <MetricKpiCard
          label={t("metrics.kpi.cpu")}
          value={percent(host?.cpuPercent)}
          detail={t("metrics.detail.cores", { count: hostInfo?.cpuCores ?? "-" })}
          icon={<Cpu />}
          tone={toneFor(host?.cpuPercent, 75, 90)}
          spark={hostPts.map((p) => p.cpuPercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.memory")}
          value={formatBytes(host?.memoryUsedBytes)}
          detail={t("metrics.detail.total", { value: formatBytes(host?.memoryTotalBytes) })}
          icon={<MemoryStick />}
          spark={hostPts.map((p) => p.memoryUsagePercent)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.network")}
          value={`${formatBytes(host?.network.rxBytesPerSec)}/s`}
          detail={t("metrics.detail.txRate", { value: formatBytes(host?.network.txBytesPerSec) })}
          icon={<Network />}
          spark={hostPts.map((p) => p.rxBytesPerSec)}
        />
      </KpiGrid>
      <div className="grid gap-5 xl:grid-cols-[2fr_1fr]">
        <ClockOffsetChart
          range={series?.range}
          title={t("metrics.chart.clockOffset")}
          state={clockChartState}
          values={clockPts.map((point) => point.offsetMs)}
          timestamps={clockPts.map((point) => point.timestamp)}
        />
        <ClockHealthPanel clock={snapshot?.clock} />
      </div>
      <div className="grid gap-5 xl:grid-cols-[2fr_1fr]">
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.hostPerformance")}
          state={state}
          unit="%"
          series={[
            { label: "CPU", color: "#6366F1", values: series?.host.map((p) => p.cpuPercent) || [] },
            { label: "Memory", color: "#10B981", values: series?.host.map((p) => p.memoryUsagePercent) || [] },
            { label: "Disk", color: "#F59E0B", values: series?.host.map((p) => p.diskUsagePercent) || [] },
            { label: "FD", color: "#EF4444", values: series?.host.map((p) => p.fdUsagePercent) || [] },
          ]}
          timestamps={series?.host.map((p) => p.timestamp) || []}
        />
        <ProcessPanel host={host} />
      </div>
      <div className="grid gap-5 xl:grid-cols-[1.3fr_1fr]">
        <DiskUsageList disks={host?.disks || []} />
        <HostInfoPanel info={hostInfo} host={host} />
      </div>
    </div>
  );
}

function ShareControlPanel({
  page,
  busy,
  onRequeue,
  onLoadMore,
}: {
  page: ShareControlDeadLetterPage | null;
  busy: string;
  onRequeue: (operationId: string) => Promise<void> | void;
  onLoadMore: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  return (
    <Card className="rounded-xl">
      <Card.Header>
        <Card.Title>{t("metrics.shareControl.title")}</Card.Title>
        <Card.Description>{t("metrics.shareControl.description")}</Card.Description>
      </Card.Header>
      <Card.Content className="grid gap-4">
        <div className="grid grid-cols-3 gap-4 border-y border-border py-3 text-sm">
          <div><span className="block text-xs text-muted-foreground">{t("metrics.shareControl.pending")}</span><strong className="tabular-nums">{formatNumber(page?.summary.pending)}</strong></div>
          <div><span className="block text-xs text-muted-foreground">{t("metrics.shareControl.dispatched")}</span><strong className="tabular-nums">{formatNumber(page?.summary.dispatched)}</strong></div>
          <div><span className="block text-xs text-muted-foreground">{t("metrics.shareControl.deadLettered")}</span><strong className="tabular-nums text-rose-600">{formatNumber(page?.summary.deadLettered)}</strong></div>
        </div>
        {page?.operations.length ? (
          <div className="divide-y divide-border border-y border-border">
            {page.operations.map((operation) => (
              <div key={operation.id} className="grid gap-2 py-3 lg:grid-cols-[minmax(0,1fr)_auto] lg:items-center">
                <div className="min-w-0 text-xs">
                  <div className="flex flex-wrap items-center gap-2">
                    <strong className="font-mono text-foreground">{operation.action}</strong>
                    <span className="break-all text-muted-foreground">{operation.shareId}</span>
                    <span className="text-muted-foreground">{t("metrics.shareControl.attempts", { count: operation.attempts })}</span>
                  </div>
                  <p className="mt-1 break-all text-muted-foreground">{operation.email} · {formatDateTime(operation.deadLetteredAt, locale)}</p>
                  {operation.lastError ? <p className="mt-1 break-words text-rose-700">{operation.errorCode ? `${operation.errorCode}: ` : ""}{operation.lastError}</p> : null}
                </div>
                {operation.canRequeue ? (
                  <Button size="sm" variant="outline" isDisabled={!!busy} onClick={() => void onRequeue(operation.id)}>
                    {busy === operation.id ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
                    {t("metrics.shareControl.requeue")}
                  </Button>
                ) : <span className="text-xs text-muted-foreground">{t("metrics.shareControl.manualOnly")}</span>}
              </div>
            ))}
          </div>
        ) : <p className="py-4 text-sm text-muted-foreground">{t("metrics.shareControl.empty")}</p>}
        {page?.nextCursor ? (
          <Button variant="outline" className="justify-self-center" isDisabled={!!busy} onClick={() => void onLoadMore()}>
            {busy === "load-more" ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
            {t("account.share.loadMore")}
          </Button>
        ) : null}
      </Card.Content>
    </Card>
  );
}

function RouterTab({
  snapshot,
  series,
  state,
  shareControl,
  shareControlBusy,
  onRequeueShareControl,
  onLoadMoreShareControl,
}: {
  snapshot: MetricsSnapshot | null;
  series: MetricsSeriesResponse | null;
  state: ChartState;
  shareControl: ShareControlDeadLetterPage | null;
  shareControlBusy: string;
  onRequeueShareControl: (operationId: string) => Promise<void> | void;
  onLoadMoreShareControl: () => Promise<void> | void;
}) {
  const { t, locale } = useLocaleText();
  const router = snapshot?.router;
  const routerPts = series?.router || [];
  const mainListener = router?.listenerFdErrors?.sshAccept;
  const sshFdTotal = router && router.sshForwardEmfileErrorsTotal + (mainListener?.emfile ?? 0) + (mainListener?.enfile ?? 0);
  const sshFdAlert = snapshot?.incidents?.some((incident) => incident.kind === "ssh_emfile" && !incident.resolvedAt);
  return (
    <div className="grid min-w-0 animate-fade-in-up grid-cols-1 gap-5">
      <StoppedTasks stoppedTasks={snapshot?.stoppedTasks} locale={locale} t={t} />
      <PublicEntries entries={snapshot?.entries} locale={locale} t={t} />
      <OtherRouters peers={snapshot?.peers} locale={locale} t={t} />
      <DatabaseHealth database={snapshot?.database} locale={locale} t={t} />
      <DatabaseLockDetails databaseLock={snapshot?.databaseLock} locale={locale} t={t} />
      <KpiGrid>
        <MetricKpiCard
          label={t("metrics.kpi.activeRoutes")}
          value={formatNumber(router?.activeRoutes)}
          detail={t("metrics.detail.pending", { count: formatNumber(router?.pendingRoutes) })}
          icon={<Route />}
          spark={routerPts.map((p) => p.activeRoutes)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.forwardListeners")}
          value={formatNumber(router?.sshForwardListeners)}
          detail={t("metrics.detail.created", { count: formatNumber(router?.sshForwardListenerCreatedTotal) })}
          icon={<Activity />}
          spark={routerPts.map((p) => p.forwardListeners)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.sshSessions")}
          value={formatNumber(router?.sshActiveSessions)}
          detail={t("metrics.detail.activeSessions")}
          icon={<Network />}
          spark={routerPts.map((p) => p.proxyInflight)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.emfile")}
          value={formatNumber(sshFdTotal)}
          detail={t("metrics.detail.tooManyFiles")}
          icon={<ServerCrash />}
          tone={sshFdAlert ? "critical" : "default"}
        />
      </KpiGrid>
      <div className="grid gap-5 xl:grid-cols-2">
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.routesVsListeners")}
          maxMode="auto"
          state={state}
          series={[
            { label: "Routes", color: "#10B981", values: series?.router.map((p) => p.activeRoutes) || [] },
            { label: "Listeners", color: "#EF4444", values: series?.router.map((p) => p.forwardListeners) || [] },
          ]}
          timestamps={series?.router.map((p) => p.timestamp) || []}
        />
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.proxyErrorCounters")}
          maxMode="auto"
          state={state}
          hint={t("metrics.chart.deltaHint")}
          zeroIsData
          series={[
            { label: "Upstream", color: "#EF4444", values: deltaSeries(series?.router.map((p) => p.proxyUpstreamErrorsTotal), routerPts.map((p) => p.processId)) },
            { label: "Health", color: "#F59E0B", values: deltaSeries(series?.router.map((p) => p.healthProbeFailuresTotal), routerPts.map((p) => p.processId)) },
            { label: t("metrics.counter.dbErrors"), color: "#8B5CF6", values: deltaSeries(series?.router.map((p) => p.dbErrorsTotal), routerPts.map((p) => p.processId)) },
          ]}
          timestamps={series?.router.map((p) => p.timestamp) || []}
        />
      </div>
      <ResourceTrendChart
        range={series?.range}
        title={t("metrics.chart.httpConnections")}
        maxMode="auto"
        state={state}
        zeroIsData
        timestamps={routerPts.map((p) => p.timestamp)}
        series={[
          { label: t("metrics.counter.httpActive"), color: "#10B981", values: routerPts.map((p) => p.httpConnections?.active) },
          { label: t("metrics.counter.httpIdle"), color: "#64748B", values: routerPts.map((p) => p.httpConnections?.idle) },
          { label: t("metrics.counter.httpUpgraded"), color: "#8B5CF6", values: routerPts.map((p) => p.httpConnections?.upgraded) },
        ]}
      />
      <ShareControlPanel page={shareControl} busy={shareControlBusy} onRequeue={onRequeueShareControl} onLoadMore={onLoadMoreShareControl} />
      <CountersTable router={router} />
    </div>
  );
}

function serviceRateTone(service?: LlmMetricsSnapshot["service"]) {
  if (!service || service.errorRate == null) return "default";
  if (service.failed >= 5 && service.errorRate >= 0.25) return "critical";
  if (service.failed >= 3 && service.errorRate >= 0.10) return "warning";
  return "default";
}

function LlmTab({
  snapshot,
  llm,
  series,
  top,
  failover,
  refusals,
  sharePerformance,
  unserved,
  state,
}: {
  snapshot: MetricsSnapshot | null;
  llm: LlmMetricsSnapshot | null;
  series: MetricsSeriesResponse | null;
  top: LlmTopResponse | null;
  failover: LlmReliabilityResponse | null;
  refusals: LlmRefusalsResponse | null;
  sharePerformance: LlmTopResponse | null;
  unserved: LlmUnservedResponse | null;
  state: ChartState;
}) {
  const { t, locale } = useLocaleText();
  const usage = llm?.usage;
  const total = usage && coverageTotal(usage);
  const sync = snapshot?.projection;
  const time = (ts?: number | null) => ts ? formatDateTime(ts * 1000, locale) : "—";
  const llmPts = series?.llm || [];
  const failoverPct = llm?.failoverSuccessRate != null ? llm.failoverSuccessRate * 100 : null;
  const cachePct = llm?.cacheHitRate != null ? llm.cacheHitRate * 100 : null;
  return (
    <div className="grid min-w-0 animate-fade-in-up grid-cols-1 gap-5">
      <Card className="rounded-2xl border border-border">
        <Card.Content className="grid gap-2 text-sm">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="font-semibold">
              {t("metrics.coverage")} · {!usage ? "—" : total
                ? t("metrics.coverageValue", { confirmed: usage.confirmed, total, rate: percent(usage.confirmed * 100 / total) })
                : llm && llm.rpm > 0 ? t("metrics.noCompletions") : t("metrics.noTraffic")}
            </span>
            <span className="text-xs text-muted-foreground">{time(llm?.windowEnd)}</span>
          </div>
          {usage && total ? (
            <p className={total > usage.confirmed ? "text-amber-800" : "text-muted-foreground"}>
              {t("metrics.coverageCounts", { pending: usage.pending, estimated: usage.estimated, missing: usage.missing, unknown: usage.unknown, breakdown: usage.breakdown, tokens: compactTokens(usage.totalTokens) })}
            </p>
          ) : null}
          <p className="text-xs text-muted-foreground">{t("metrics.tpmDefinition")}</p>
          {sync ? (
            <div className="grid gap-1 border-t border-border pt-2 text-xs text-muted-foreground">
              <p>{t("metrics.sync", { pending: sync.pending, proxy: sync.proxyQueue, dropped: sync.proxyDropped, errors: sync.failures })}
                {sync.backfilling ? " · " + t("metrics.backfill") : null}
              </p>
              <p>{t("metrics.syncTimes", { checked: time(sync.lastSuccessAt), wrote: time(sync.lastWriteAt),
                age: sync.oldestPendingAt ? Math.max(0, (snapshot?.sampledAt ?? 0) - sync.oldestPendingAt) : 0 })}</p>
            </div>
          ) : null}
        </Card.Content>
      </Card>
      <KpiGrid>
        <MetricKpiCard
          label={t("metrics.kpi.rpm")}
          value={fixed(llm?.rpm)}
          detail={t("metrics.rpmDetail", { count: formatNumber(llm?.inflight) })}
          icon={<BrainCircuit />}
          emphasize
          spark={llmPts.map((p) => p.rpm)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.tpm")}
          value={compactTokens(llm?.tpm)}
          detail={t("metrics.detail.inOut", {
            in: compactTokens(llm?.inputTpm),
            out: compactTokens(llm?.outputTpm),
          })}
          icon={<Activity />}
          spark={llmPts.map((p) => p.tpm)}
        />
        <MetricKpiCard
          label="TTFT"
          value={llm?.averageTtftMs != null ? `${fixed(llm.averageTtftMs)} ms` : "-"}
          detail={t("metrics.detail.validSamples", { count: formatNumber(llm?.ttftSampleCount) })}
          icon={<Timer />}
          spark={llmPts.map((point) => point.averageTtftMs)}
        />
        <MetricKpiCard
          label="TPS"
          value={llm?.averageTps != null ? `${fixed(llm.averageTps)} tok/s` : "-"}
          detail={t("metrics.detail.validSamples", { count: formatNumber(llm?.tpsSampleCount) })}
          icon={<Zap />}
          spark={llmPts.map((point) => point.averageTps)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.cacheHit")}
          value={cachePct != null ? percent(cachePct) : "-"}
          detail={t("metrics.detail.cacheHit")}
          icon={<Gauge />}
        />
        <MetricKpiCard
          label={t("metrics.llm.serviceRate")}
          value={llm?.service ? (llm.service.errorRate == null ? t("metrics.llm.noSamples") : percent(llm.service.errorRate * 100)) : "—"}
          detail={llm?.service ? t("metrics.llm.serviceCounts", {
            failed: llm.service.failed, cancelled: llm.service.cancelled, rejected: llm.service.rejected,
            pending: llm.service.pending, unknown: llm.service.unknown, eligible: llm.service.succeeded + llm.service.failed,
          }) : undefined}
          icon={<AlertTriangle />}
          tone={serviceRateTone(llm?.service)}
        />
        <MetricKpiCard
          label={t("metrics.kpi.failover")}
          value={failoverPct != null ? percent(failoverPct) : "-"}
          detail={t("metrics.retryCount", { count: formatNumber(llm?.retriedRequests) })}
          icon={<Shuffle />}
          tone={failoverPct != null && failoverPct < 90 ? "warning" : "default"}
        />
      </KpiGrid>
      <div className="grid gap-5 xl:grid-cols-2">
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.llm.serviceRate")}
          state={state}
          unit="%"
          zeroIsData
          series={[{ label: t("metrics.llm.serviceRate"), color: "#EF4444",
            values: llmPts.map((p) => p.service?.errorRate == null ? null : p.service.errorRate * 100) }]}
          timestamps={llmPts.map((p) => p.timestamp)}
        />
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.llm.outcomeCounts")}
          maxMode="auto"
          state={state}
          series={[
            { label: t("metrics.llm.serviceFailures"), color: "#EF4444", values: llmPts.map((p) => p.service?.failed) },
            { label: t("metrics.llm.downstreamCancelled"), color: "#64748B", values: llmPts.map((p) => p.service?.cancelled) },
            { label: t("metrics.llm.policyRejected"), color: "#9333EA", values: llmPts.map((p) => p.service?.rejected) },
            { label: t("metrics.llm.unknown"), color: "#2563EB", values: llmPts.map((p) => p.service?.unknown) },
          ]}
          zeroIsData
          timestamps={llmPts.map((p) => p.timestamp)}
        />
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.requestErrorTrend")}
          maxMode="auto"
          state={state}
          series={[
            { label: "RPM", color: "#06B6D4", values: llmPts.map((p) => p.rpm) },
            { label: t("metrics.series.rateLimited"), color: "#F59E0B", values: llmPts.map((p) => p.rateLimitPerMinute) },
            { label: t("metrics.series.concurrencyLimited"), color: "#0F766E", values: llmPts.map((p) => p.concurrencyPerMinute) },
          ]}
          timestamps={llmPts.map((p) => p.timestamp)}
        />
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.tokenTrend")}
          zeroIsData
          maxMode="auto"
          state={state}
          unit="tok/min"
          series={[
            { label: "TPM", color: "#8B5CF6", values: series?.llm.map((p) => p.tpm) || [] },
            { label: "Input", color: "#6366F1", values: series?.llm.map((p) => p.inputTpm) || [] },
            { label: "Output", color: "#10B981", values: series?.llm.map((p) => p.outputTpm) || [] },
          ]}
          timestamps={series?.llm.map((p) => p.timestamp) || []}
        />
      </div>
      <div className="grid gap-5 xl:grid-cols-2">
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.ttftTrend")}
          maxMode="auto"
          state={state}
          unit="ms"
          series={[
            { label: t("metrics.series.average"), color: "#0F766E", values: llmPts.map((point) => point.ttftSampleCount > 0 ? point.averageTtftMs : null) },
            { label: "P95", color: "#F59E0B", values: llmPts.map((point) => point.ttftSampleCount > 0 ? point.p95TtftMs : null) },
          ]}
          timestamps={llmPts.map((point) => point.timestamp)}
        >
          <HeldRepliesNote t={t} longReplies={llm?.longReplies} heldReplies={llm?.heldReplies} />
        </ResourceTrendChart>
        <ResourceTrendChart
          range={series?.range}
          title={t("metrics.chart.tpsTrend")}
          maxMode="auto"
          state={state}
          unit="tok/s"
          series={[
            { label: t("metrics.series.average"), color: "#0052FF", values: llmPts.map((point) => point.tpsSampleCount > 0 ? point.averageTps : null) },
          ]}
          timestamps={llmPts.map((point) => point.timestamp)}
        />
      </div>
      {refusals ? (
        <Card className="min-w-0 rounded-xl">
          <Card.Header>
            <Card.Title>{t("metrics.refusals.title")}</Card.Title>
          </Card.Header>
          <Card.Content className="min-w-0">
            <RefusalsTable items={refusals.items} locale={locale} t={t} />
          </Card.Content>
        </Card>
      ) : null}
      <SharePerformanceTable data={sharePerformance} />
      {unserved ? (
        <Card className="min-w-0 rounded-xl">
          <Card.Header>
            <Card.Title>{t("metrics.unserved.title")}</Card.Title>
          </Card.Header>
          <Card.Content className="min-w-0">
            <UnservedTable data={unserved} locale={locale} t={t} />
          </Card.Content>
        </Card>
      ) : null}
      <div className="grid gap-5 xl:grid-cols-[1fr_1fr]">
        <ModelSubstitutionPanel data={failover} />
        <TopConsumersTable top={top} />
      </div>
    </div>
  );
}

function EventsTab({ events }: { events: MetricEvent[] }) {
  return (
    <div className="grid animate-fade-in-up gap-5">
      <MetricEventsList events={events} full />
    </div>
  );
}
