"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { MotionConfig } from "motion/react";
import { CircleDot, Loader2 } from "lucide-react";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, AGENT_KEYS } from "@/lib/model-routing";
import { TRAFFIC_WINDOW_MS, protocolTrafficSummary, trafficEnded, wasForwarded } from "@/lib/model-routing-traffic";
import { requestHadFailure, requestTool } from "@/lib/model-routing-view";
import type { GatewayRequestPage, ModelRouteTrafficEvent, ModelRouteTrafficSnapshot, UserModelRoutingShare } from "@/lib/types";
import { LIVE_REQUESTS, useGatewayRequestHistory, type RequestFilters } from "@/lib/use-gateway-request-history";
import type { ModelRoutingTrafficStatus } from "@/lib/use-model-routing-traffic";
import { cn } from "@/lib/utils";
import { ModelHubRequestRow, focusRing, type RequestContext } from "./model-hub-request-row";

type Props = Omit<RequestContext, "byId"> & {
  viewerKey?: string;
  history?: ModelRouteTrafficSnapshot["history"];
  events: ModelRouteTrafficEvent[];
  shares: UserModelRoutingShare[];
  status: ModelRoutingTrafficStatus;
  captureUntil?: string | null;
  initialOpen?: string | null;
  locale: AppLocale;
};
type ViewProps = Props & {
  filters: RequestFilters;
  change: (filters: RequestFilters) => void;
  snapshot: ReturnType<typeof useGatewayRequestHistory>;
};
type Counts = NonNullable<GatewayRequestPage["tools"]>;
const PAGE = 40;
const WINDOW_MINUTES = TRAFFIC_WINDOW_MS / 60_000;
const ranges = ["15m", "24h", "7d"] as const;
const rangeKeys: Record<RequestFilters["range"], MessageKey> = {
  "15m": "gateway.requests.live", "24h": "gateway.requests.day", "7d": "gateway.requests.week",
};
export const chip = (on: boolean) => cn("inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors duration-200 pointer-coarse:h-11", focusRing,
  on ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900");
export const gatewayHistoryDate = (locale: AppLocale) => new Intl.DateTimeFormat(locale, {
  month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
});
const action = cn("h-9 shrink-0 pointer-coarse:h-11", focusRing);
const toolOf = (event: ModelRouteTrafficEvent) => requestTool(event) || "unknown";
const hasHistory = (mode: Props["history"]) => mode === "on" || mode === "failing";

function liveCounts(events: ModelRouteTrafficEvent[]) {
  const counts: Counts = {};
  for (const event of events) {
    const key = toolOf(event);
    counts[key] = (counts[key] || 0) + 1;
  }
  return counts;
}

/** Ticks only while something on screen is still in progress. */
function useNow(active: boolean) {
  const [now, setNow] = React.useState(() => Date.now());
  React.useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

export function ModelHubRequests(props: Props) {
  const [selection, change] = React.useState(LIVE_REQUESTS);
  const filters: RequestFilters = hasHistory(props.history) ? selection : { ...selection, range: "15m" };
  const snapshot = useGatewayRequestHistory(props.viewerKey ?? "", filters);
  return <ModelHubRequestView {...props} filters={filters} change={change} snapshot={snapshot} />;
}

export function ModelHubRequestView(props: ViewProps) {
  const { events, status, history, filters, change, snapshot, t } = props;
  const { range, tool, trouble } = filters;
  const enabled = hasHistory(history);
  const { page } = snapshot;
  const live = range === "15m" || page?.available === false;
  const counts = live ? liveCounts(events) : snapshot.tools ?? {};
  const total = Object.values(counts).reduce((sum, n) => sum + n, 0);
  const chips = [...AGENT_KEYS, "unknown" as const].filter(key => counts[key] || key === tool);
  const troubleButton = <button type="button" aria-pressed={trouble} className={chip(trouble)} onClick={() => change({ ...filters, trouble: !trouble })}>
    <CircleDot className={cn("size-3.5", trouble ? "text-sky-600" : "text-slate-400")} aria-hidden />{t("gateway.requests.troubleOnly")}
  </button>;
  const loading = <p role="status" className="flex items-center gap-2 px-4 py-6 text-xs text-slate-500">
    <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" aria-hidden />{t("common.loading")}
  </p>;
  if (status === "idle") return loading;
  if (status === "unsupported") {
    return <p className="rounded-xl border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500">{t("modelHub.traffic.unsupported")}</p>;
  }
  return <MotionConfig reducedMotion="user">
    <section className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm" aria-label={t("gateway.view.requests")} aria-busy={snapshot.loading}>
      <div className="grid min-w-0 gap-2 border-b border-slate-200 p-3">
        {enabled ? <div className="flex min-w-0 items-center justify-between gap-2 overflow-x-auto">
          <div role="group" aria-label={t("gateway.requests.range")} className="flex shrink-0 gap-1">
            {ranges.map(value => <button key={value} type="button" aria-pressed={range === value} className={chip(range === value)}
              onClick={() => change({ ...filters, range: value })}>{t(rangeKeys[value])}</button>)}
          </div>
          {troubleButton}
        </div> : null}
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <div role="group" aria-label={t("gateway.requests.tools")} className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto max-sm:basis-full">
            <button type="button" aria-pressed={tool === "all"} className={chip(tool === "all")} onClick={() => change({ ...filters, tool: "all" })}>
              {t("gateway.requests.all")}<span className={cn("tabular-nums", tool === "all" ? "text-sky-600" : "text-slate-400")}>{total}</span>
            </button>
            {chips.map(key => <button key={key} type="button" aria-pressed={tool === key} className={chip(tool === key)} onClick={() => change({ ...filters, tool: key })}>
              {key === "unknown" ? t("gateway.requests.unknown") : AGENT_DISPLAY_NAMES[key]}
              <span className={cn("tabular-nums", tool === key ? "text-sky-600" : "text-slate-400")}>{counts[key] || 0}</span>
            </button>)}
          </div>
          {!enabled && troubleButton}
        </div>
      </div>
      {page?.available === false ? <div role="status" className="flex flex-wrap items-center gap-2 border-b border-amber-300 bg-amber-50 px-4 py-2 text-xs text-amber-800">
        {t("gateway.requests.unavailable")}
        <Button size="sm" variant="outline" className={action} isDisabled={snapshot.loading} onPress={() => void snapshot.refresh()}>{t("common.retry")}</Button>
      </div> : null}
      {live || page ? <RequestList key={`${range}:${tool}:${trouble}:${live}`} {...props} total={total} /> : loading}
    </section>
  </MotionConfig>;
}

function RequestList(props: ViewProps & { total: number }) {
  const { events, shares, history, status, filters, change, snapshot, total, captureUntil, initialOpen, locale, t } = props;
  const [limit, setLimit] = React.useState(PAGE);
  const [open, setOpen] = React.useState<string | null>(initialOpen ?? null);
  const [heldAt, setHeldAt] = React.useState<string | null>(null);
  const { range, tool, trouble } = filters;
  const saved = snapshot.page?.available ? snapshot.page : null;
  const moreFailed = snapshot.state === "moreFailed";
  React.useEffect(() => {
    if (saved && open && !saved.events.some(event => event.sequence === open)) setOpen(null);
  }, [saved, open]);
  // Only the live list holds new arrivals behind the expanded request.
  const waiting = !saved && open && heldAt ? Math.max(0, events.findIndex(e => e.sequence === heldAt)) : 0;
  const settled = waiting ? events.slice(waiting) : events;
  const rows = saved?.events ?? settled.filter(e => (tool === "all" || toolOf(e) === tool) && (!trouble || requestHadFailure(e)));
  const visible = saved ? rows : rows.slice(0, limit);
  const summary = saved?.summary ?? {
    ...protocolTrafficSummary(rows), switched: rows.filter(e => e.attempts.filter(wasForwarded).length > 1).length,
  };
  const now = useNow(visible.some(event => !trafficEnded(event)));
  const { protocolLabel, ruleAction, onOpenRule } = props;
  const context: RequestContext = { protocolLabel, ruleAction, onOpenRule, t, byId: new Map(shares.map(share => [share.shareId, share])) };
  const date = React.useMemo(() => gatewayHistoryDate(locale), [locale]);
  const captureTime = captureUntil && Number.isFinite(Date.parse(captureUntil))
    ? new Date(captureUntil).toLocaleString(locale, { hour12: false, month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" }) : captureUntil;
  const enabled = hasHistory(history);
  return <>
    <div className="flex min-w-0 flex-wrap items-center gap-x-5 gap-y-1 px-4 py-3 text-[13px] tabular-nums text-slate-600">
      <span className="font-medium text-slate-900">{saved
        ? t("gateway.requests.historyTotal", { range: t(rangeKeys[range]), count: summary.total })
        : t("gateway.requests.total", { minutes: WINDOW_MINUTES, count: summary.total })}</span>
      {summary.ended ? <span>{t("gateway.requests.success", { rate: Math.round((summary.succeeded / summary.ended) * 100) })}</span> : null}
      {summary.switched ? <span>{t("gateway.requests.switched", { count: summary.switched })}</span> : null}
      {saved ? <>
        <Button size="sm" variant="outline" className={action} isDisabled={snapshot.loading} onPress={() => void snapshot.refresh()}>{t("gateway.requests.refresh")}</Button>
        <span className="text-xs text-slate-500">{t("gateway.requests.kept")}
          {saved.oldestAt ? ` · ${t("gateway.requests.oldest", { time: date.format(new Date(saved.oldestAt)) })}` : ""}
        </span>
        {history === "failing" ? <span role="status" className="text-amber-700">{t("gateway.requests.behind")}</span> : null}
      </> : <>
        {status === "error" ? <span role="status" className="text-amber-700">{t("modelHub.traffic.error")}</span> : null}
        {range === "15m" && (history === "failing"
          ? <span role="status" className="text-amber-700">{t("gateway.requests.failing")}</span>
          : status !== "error" && <span className="text-xs text-slate-500">{t(enabled ? "gateway.requests.earlier" : "gateway.requests.retention")}</span>)}
      </>}
    </div>
    {captureTime ? <p role="note" className="border-t border-slate-200 px-4 py-2.5 text-xs text-slate-500">{t("modelHub.agent.capture.notice", { time: captureTime })}</p> : null}
    {waiting ? <button type="button" onClick={() => { setOpen(null); setHeldAt(null); }}
      className={cn("flex min-h-10 w-full items-center justify-center border-t border-slate-200 bg-sky-50 text-xs font-medium text-sky-800 hover:bg-sky-100", focusRing)}>
      {t("gateway.requests.held", { count: waiting })}
    </button> : null}
    {visible.length ? <ol className="min-w-0">
      {visible.map(event => <ModelHubRequestRow key={event.sequence} event={event} context={context} now={now} locale={locale}
        date={saved ? date : undefined} open={open === event.sequence} onToggle={() => {
          const closing = open === event.sequence;
          setHeldAt(saved || closing ? null : settled[0]?.sequence ?? null);
          setOpen(closing ? null : event.sequence);
        }} />)}
    </ol> : <div className="m-3 grid justify-items-center gap-2 rounded-lg border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500">
      {total ? t("gateway.requests.noMatch") : saved ? t("gateway.requests.historyEmpty") : <>
        <strong className="font-semibold text-slate-900">{t(enabled ? "gateway.requests.liveEmpty" : "gateway.requests.empty")}</strong>
        <span>{t("gateway.requests.emptyHint")}</span>
        {enabled && range === "15m" ? <Button size="sm" variant="outline" className={action}
          onPress={() => change({ ...filters, range: "24h" })}>{t("gateway.requests.seeDay")}</Button> : null}
      </>}
    </div>}
    {(saved ? saved.next : rows.length > limit) ? <div className="flex flex-wrap items-center justify-center gap-x-2 border-t border-slate-200 text-xs">
      {moreFailed ? <span role="status" className="text-amber-700">{t("gateway.requests.loadMoreFailed")}</span> : null}
      <button type="button" disabled={snapshot.loading} onClick={() => saved ? void snapshot.more() : setLimit(value => value + PAGE)}
        className={cn("flex min-h-11 items-center justify-center font-medium text-primary hover:bg-slate-50", moreFailed ? "px-3" : "w-full", focusRing)}>
        {saved ? t(snapshot.state === "loadingMore" ? "common.loading" : moreFailed ? "common.retry" : "gateway.requests.loadMore")
          : t("gateway.requests.more", { count: Math.min(PAGE, rows.length - limit) })}
      </button>
    </div> : null}
  </>;
}
