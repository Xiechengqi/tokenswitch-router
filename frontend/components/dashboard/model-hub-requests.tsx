"use client";

// The viewer's own gateway requests from the last 15 minutes, each with a plain
// account of why it went where it did. Facts the Router observed, nothing more.
import * as React from "react";
import { motion, MotionConfig } from "motion/react";
import { ArrowRight, ChevronDown, CircleDot, Loader2 } from "lucide-react";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, AGENT_KEYS } from "@/lib/model-routing";
import { TRAFFIC_WINDOW_MS, is2xx, protocolTrafficSummary, tokenCountNoteKey, trafficAgentInfo, trafficAgentRouted, trafficEnded, wasForwarded } from "@/lib/model-routing-traffic";
import { attemptReason, attemptSeconds, fixedAnswerModel, gatewayRefusalKey, httpFailureKey, requestHadFailure, requestTool, shareDisplayName } from "@/lib/model-routing-view";
import type { AgentKey, ModelRouteAttempt, ModelRouteTrafficEvent, ModelRoutingApp, UserModelRoutingShare } from "@/lib/types";
import type { ModelRoutingTrafficStatus } from "@/lib/use-model-routing-traffic";
import { cn } from "@/lib/utils";
import { ModelHubLayerLogo } from "./model-hub-tool-list";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export type RequestFilter = "all" | "unknown" | AgentKey;
const PAGE = 40;
const WINDOW_MINUTES = TRAFFIC_WINDOW_MS / 60_000;
const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const chip = (on: boolean) => cn("inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors duration-200 pointer-coarse:h-11", focusRing,
  on ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900");

const seconds = (ms?: number) => ((ms || 0) / 1000).toFixed(1);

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

type HopState = "ok" | "bad" | "quota" | "left" | "live" | "skip";
function hopState(event: ModelRouteTrafficEvent, attempt: ModelRouteAttempt, last: boolean): HopState {
  if (attempt.outcome === "waiting") return "live";
  if (attempt.outcome !== "response") return "skip";
  if (attempt.reason === "quota") return "quota";
  if (last && event.answerEnd) return event.answerEnd === "client_left" ? "left" : "bad";
  if (!is2xx(attempt.statusCode) || last && event.phase === "interrupted") return "bad";
  return last && !trafficEnded(event) ? "live" : "ok";
}
const HOP_TONES: Record<HopState, string> = {
  ok: "border-emerald-200 bg-emerald-50 text-emerald-800",
  bad: "border-rose-200 bg-rose-50 text-rose-700",
  quota: "border-amber-300 bg-amber-50 text-amber-800",
  left: "border-slate-300 bg-slate-50 text-slate-600",
  live: "border-sky-300 bg-sky-50 text-sky-800",
  skip: "border-dashed border-slate-300 bg-white text-slate-500",
};

function Hop({ name, state, status }: { name: string; state: HopState; status?: number }) {
  return <span className={cn("inline-flex h-[1.375rem] min-w-0 max-w-full items-center gap-1.5 rounded-md border px-1.5 font-mono text-[11px]", HOP_TONES[state])}>
    <span className="min-w-0 truncate">{name}</span>
    {state !== "live" && status !== undefined ? <span className="shrink-0 tabular-nums">{status}</span> : null}
  </span>;
}

function attemptNote(event: ModelRouteTrafficEvent, attempt: ModelRouteAttempt, last: boolean, share: UserModelRoutingShare | undefined, t: T) {
  if (last && event.answerEnd === "client_left" && attempt.outcome === "response" && attempt.statusCode === undefined) {
    return t("gateway.why.leftWaiting", { n: attemptSeconds(attempt) });
  }
  if (last && event.answerEnd) return t(`gateway.why.answer.${event.answerEnd}`) || t("gateway.why.failed");
  const reason = attemptReason(attempt, last, share, t);
  if (reason) return reason;
  const state = hopState(event, attempt, last);
  if (state === "live") return t("gateway.why.answering");
  if (state === "ok") return t("gateway.why.answered");
  return t("gateway.why.interrupted");
}

function RequestReason({ event, shares, protocolLabel, onOpenRule, ruleExists, t }: {
  event: ModelRouteTrafficEvent; shares: UserModelRoutingShare[]; protocolLabel: (app: ModelRoutingApp) => string;
  onOpenRule: (routeId: string) => void; ruleExists: (routeId: string) => boolean; t: T;
}) {
  const info = trafficAgentInfo(event);
  const agent = info.agentKey ? AGENT_DISPLAY_NAMES[info.agentKey] : "";
  const byId = new Map(shares.map(share => [share.shareId, share]));
  const layer = info.matchedLayer === "agent" && trafficAgentRouted(info) ? agent : t("gateway.tools.default");
  const countNote = tokenCountNoteKey(event);
  const fixed = event.targetShareId && is2xx(event.statusCode) ? fixedAnswerModel(byId.get(event.targetShareId), event.appType, event.requestedModel) : null;
  const term = "pt-px text-xs text-slate-500";
  return (
    <dl className="grid min-w-0 grid-cols-[4rem_minmax(0,1fr)] gap-x-4 gap-y-2.5 px-4 pb-4 pt-1 text-[13px] text-slate-700 sm:pl-[6.25rem]">
      <dt className={term}>{t("gateway.why.tool")}</dt>
      <dd>{info.conflict ? t("gateway.why.conflict") : !agent ? t("gateway.why.notRecognized")
        : t(info.observed ? "gateway.why.observed" : "gateway.why.recognized", { agent })}</dd>
      <dt className={term}>{t("gateway.why.rule")}</dt>
      <dd className="min-w-0 [overflow-wrap:anywhere]">
        {event.routeId ? <>
          {info.inherited && agent && !info.observed ? `${t("gateway.why.inherited", { agent })} ` : ""}
          {layer} › {protocolLabel(event.appType)} › <strong className="font-semibold text-slate-900">{event.matchedWildcard ? t("gateway.rule.others") : event.requestedModel}</strong>{" "}
          {ruleExists(event.routeId) ? <button type="button" onClick={() => onOpenRule(event.routeId!)}
            className={cn("ml-1 rounded text-xs font-medium text-primary hover:underline", focusRing)}>{t("gateway.why.openRule")}</button>
            : <span className="ml-1 text-xs text-slate-500">{t("gateway.why.ruleGone")}</span>}
        </> : t(gatewayRefusalKey(event.errorCode))}
        {countNote ? <p className="mt-1.5 text-xs text-slate-600">{t(countNote)}</p> : null}
      </dd>
      {event.attempts.length ? <>
        <dt className={term}>{t("gateway.why.tried")}</dt>
        <dd className="min-w-0"><ol className="grid gap-1.5">
          {event.attempts.map((attempt, index) => {
            const last = index === event.attempts.length - 1;
            const share = byId.get(attempt.targetShareId);
            return <li key={`${attempt.targetShareId}:${index}`} className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              <Hop name={shareDisplayName(share, attempt.targetShareId)} state={hopState(event, attempt, last)} status={attempt.statusCode} />
              <span className={cn("min-w-0 text-xs [overflow-wrap:anywhere]", attempt.reason === "quota" ? "text-amber-800"
                : last && event.answerEnd && event.answerEnd !== "client_left" ? "text-rose-700" : "text-slate-500")}>{attemptNote(event, attempt, last, share, t)}</span>
            </li>;
          })}
        </ol>
        {fixed ? <p className="mt-1.5 text-xs text-amber-700">{t("gateway.why.fixedModel", { model: fixed })}</p> : null}</dd>
      </> : null}
      {trafficEnded(event) && event.headersMs !== undefined ? <>
        <dt className={term}>{t("gateway.why.timing")}</dt>
        <dd className="tabular-nums">{t("gateway.why.firstByte", { first: seconds(event.headersMs), total: seconds(event.durationMs) })}</dd>
      </> : null}
    </dl>
  );
}

function ToolCell({ event, t }: { event: ModelRouteTrafficEvent; t: T }) {
  const tool = requestTool(event);
  return <span className="flex min-w-0 items-center gap-2">
    <ModelHubLayerLogo layer={tool} size="sm" />
    <span className={cn("truncate text-xs", tool ? "font-medium text-slate-900" : "text-slate-500")}>
      {tool ? AGENT_DISPLAY_NAMES[tool] : t(trafficAgentInfo(event).conflict ? "modelHub.agent.traffic.conflict" : "gateway.requests.unknown")}
    </span>
  </span>;
}

function RequestTime({ event, now, t }: { event: ModelRouteTrafficEvent; now: number; t: T }) {
  if (!trafficEnded(event)) {
    return <span className="inline-flex items-center gap-1.5 whitespace-nowrap text-xs tabular-nums text-primary">
      <span aria-hidden className="model-route-dot model-route-dot-live bg-primary" />
      <span className="sr-only">{t("gateway.requests.answering")}</span>
      {t("gateway.requests.seconds", { seconds: seconds(Math.max(0, now - Date.parse(event.startedAt))) })}
    </span>;
  }
  return <span className="whitespace-nowrap text-xs tabular-nums text-slate-500">{event.durationMs === undefined ? "" : t("gateway.requests.seconds", { seconds: seconds(event.durationMs) })}</span>;
}

export function ModelHubRequests({ events, shares, status, captureUntil = null, protocolLabel, ruleExists, onOpenRule, initialOpen = null, locale, t }: {
  events: ModelRouteTrafficEvent[]; shares: UserModelRoutingShare[]; status: ModelRoutingTrafficStatus;
  captureUntil?: string | null;
  protocolLabel: (app: ModelRoutingApp) => string;
  ruleExists: (routeId: string) => boolean; onOpenRule: (routeId: string) => void;
  /** Sequence of the request shown open at first. */
  initialOpen?: string | null;
  locale: AppLocale; t: T;
}) {
  const [filter, setFilter] = React.useState<RequestFilter>("all");
  const [troubleOnly, setTroubleOnly] = React.useState(false);
  const [limit, setLimit] = React.useState(PAGE);
  const [open, setOpen] = React.useState<string | null>(initialOpen);
  // While a request is open the list holds still: the newest request at that
  // moment stays on top and later ones wait behind a button.
  const [heldAt, setHeldAt] = React.useState<string | null>(null);
  const heldIndex = open && heldAt ? events.findIndex(event => event.sequence === heldAt) : 0;
  const waiting = Math.max(0, heldIndex);
  const settled = waiting ? events.slice(waiting) : events;
  const toolOf = (event: ModelRouteTrafficEvent): RequestFilter => requestTool(event) || "unknown";
  const counts = new Map<RequestFilter, number>();
  for (const event of events) counts.set(toolOf(event), (counts.get(toolOf(event)) || 0) + 1);
  const chips: RequestFilter[] = [...AGENT_KEYS, "unknown" as const].filter(key => counts.has(key) || key === filter);
  const rows = settled.filter(event => (filter === "all" || toolOf(event) === filter) && (!troubleOnly || requestHadFailure(event)));
  const visible = rows.slice(0, limit);
  const summary = protocolTrafficSummary(rows);
  // Shares passed over without being asked do not count as a switch.
  const switched = rows.filter(event => event.attempts.filter(wasForwarded).length > 1).length;
  const now = useNow(visible.some(event => !trafficEnded(event)));
  const byId = new Map(shares.map(share => [share.shareId, share]));

  if (status === "idle") {
    return <p className="flex items-center gap-2 rounded-xl border border-slate-200 bg-white px-4 py-6 text-xs text-slate-500">
      <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" aria-hidden />{t("common.loading")}
    </p>;
  }
  if (status === "unsupported") {
    return <p className="rounded-xl border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500">{t("modelHub.traffic.unsupported")}</p>;
  }
  const captureTime = captureUntil && Number.isFinite(Date.parse(captureUntil))
    ? new Date(captureUntil).toLocaleString(locale, { hour12: false, month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" }) : captureUntil;
  return (
    <MotionConfig reducedMotion="user">
      <section className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm" aria-label={t("gateway.view.requests")}>
        <div className="flex min-w-0 flex-wrap items-center gap-2 border-b border-slate-200 p-3">
          <div role="group" aria-label={t("gateway.requests.tools")} className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto max-sm:basis-full">
            <button type="button" aria-pressed={filter === "all"} className={chip(filter === "all")} onClick={() => setFilter("all")}>
              {t("gateway.requests.all")}<span className={cn("tabular-nums", filter === "all" ? "text-sky-600" : "text-slate-400")}>{events.length}</span>
            </button>
            {chips.map(key => <button key={key} type="button" aria-pressed={filter === key} className={chip(filter === key)} onClick={() => setFilter(key)}>
              {key === "unknown" || key === "all" ? t("gateway.requests.unknown") : AGENT_DISPLAY_NAMES[key]}
              <span className={cn("tabular-nums", filter === key ? "text-sky-600" : "text-slate-400")}>{counts.get(key) || 0}</span>
            </button>)}
          </div>
          <button type="button" aria-pressed={troubleOnly} className={chip(troubleOnly)} onClick={() => setTroubleOnly(value => !value)}>
            <CircleDot className={cn("size-3.5", troubleOnly ? "text-sky-600" : "text-slate-400")} aria-hidden />{t("gateway.requests.troubleOnly")}
          </button>
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-x-5 gap-y-1 px-4 py-3 text-[13px] tabular-nums text-slate-600">
          <span className="font-medium text-slate-900">{t("gateway.requests.total", { minutes: WINDOW_MINUTES, count: summary.total })}</span>
          {summary.ended ? <span>{t("gateway.requests.success", { rate: Math.round((summary.succeeded / summary.ended) * 100) })}</span> : null}
          {switched ? <span>{t("gateway.requests.switched", { count: switched })}</span> : null}
          {status === "error" ? <span role="status" className="text-amber-700">{t("modelHub.traffic.error")}</span>
            : <span className="text-xs text-slate-500">{t("gateway.requests.retention")}</span>}
        </div>
        {captureTime ? <p role="note" className="border-t border-slate-200 px-4 py-2.5 text-xs text-slate-500">{t("modelHub.agent.capture.notice", { time: captureTime })}</p> : null}
        {waiting ? <button type="button" onClick={() => { setOpen(null); setHeldAt(null); }}
          className={cn("flex min-h-10 w-full items-center justify-center border-t border-slate-200 bg-sky-50 text-xs font-medium text-sky-800 hover:bg-sky-100", focusRing)}>
          {t("gateway.requests.held", { count: waiting })}
        </button> : null}
        {visible.length ? <ol className="min-w-0">
          {visible.map(event => {
            const on = open === event.sequence;
            return <motion.li key={event.sequence} initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ duration: 0.3 }} className="min-w-0 border-t border-slate-200">
              <button type="button" aria-expanded={on} onClick={() => {
                setHeldAt(on ? null : settled[0]?.sequence || null);
                setOpen(on ? null : event.sequence);
              }} className={cn("grid min-h-12 w-full min-w-0 grid-cols-[minmax(0,1fr)_auto_1rem] items-center gap-x-3 gap-y-1.5 px-4 py-2.5 text-left transition-colors duration-150 hover:bg-slate-50 sm:grid-cols-[4.25rem_8rem_minmax(0,12rem)_minmax(0,1fr)_auto_1rem] sm:py-1.5", focusRing, on && "bg-slate-50")}>
                <time dateTime={event.startedAt} className="font-mono text-xs tabular-nums text-slate-500 max-sm:hidden">
                  {new Date(event.startedAt).toLocaleTimeString(locale, { hour12: false })}
                </time>
                <ToolCell event={event} t={t} />
                <span className="truncate font-mono text-xs text-slate-900 max-sm:order-4 max-sm:col-span-3" title={event.requestedModel}>{event.requestedModel}</span>
                <span className="flex min-w-0 flex-wrap items-center gap-1 max-sm:order-5 max-sm:col-span-3">
                  <RequestPath event={event} open={on} byId={byId} t={t} />
                </span>
                <span className="flex items-center justify-self-end"><RequestTime event={event} now={now} t={t} /></span>
                <ChevronDown aria-hidden className={cn("size-4 text-slate-400 transition-transform duration-200", on && "rotate-180")} />
              </button>
              {on ? <div className="bg-slate-50"><RequestReason event={event} shares={shares} protocolLabel={protocolLabel} ruleExists={ruleExists} onOpenRule={onOpenRule} t={t} /></div> : null}
            </motion.li>;
          })}
        </ol> : <div className="m-3 grid justify-items-center gap-1 rounded-lg border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500">
          {events.length ? t("gateway.requests.noMatch") : <><strong className="font-semibold text-slate-900">{t("gateway.requests.empty")}</strong><span>{t("gateway.requests.emptyHint")}</span></>}
        </div>}
        {rows.length > limit ? <button type="button" onClick={() => setLimit(value => value + PAGE)}
          className={cn("flex min-h-11 w-full items-center justify-center border-t border-slate-200 text-xs font-medium text-primary hover:bg-slate-50", focusRing)}>
          {t("gateway.requests.more", { count: Math.min(PAGE, rows.length - limit) })}
        </button> : null}
      </section>
    </MotionConfig>
  );
}

function RequestPath({ event, open, byId, t }: {
  event: ModelRouteTrafficEvent; open: boolean; byId: Map<string, UserModelRoutingShare>; t: T;
}) {
  if (!event.routeId) return <span className={cn("min-h-[1.375rem] min-w-0 rounded-md border px-1.5 py-0.5 text-[11px] [overflow-wrap:anywhere]", HOP_TONES.bad)}>
    {t(gatewayRefusalKey(event.errorCode))}{event.statusCode ? ` ${event.statusCode}` : ""}
  </span>;

  // A busy Share can supply the final 429 even when later candidates were skipped.
  const { attempts, statusCode } = event;
  const tried = attempts.filter(wasForwarded);
  const final = attempts.find(a => a.targetShareId === event.targetShareId) ?? tried.at(-1) ?? attempts.at(-1);
  const hops = tried.length ? attempts.filter(a => wasForwarded(a) || a === final) : attempts;
  const failed = trafficEnded(event) && (event.phase === "interrupted" || !is2xx(statusCode));
  const showNote = (!open || !attempts.length) && (event.answerEnd || failed);
  return <>
    {hops.map((attempt, index) => <React.Fragment key={attempt.targetShareId}>
      {index ? <><ArrowRight className="size-3 shrink-0 text-slate-400" aria-hidden /><span className="sr-only">{t("modelHub.traffic.then")}</span></> : null}
      <Hop name={shareDisplayName(byId.get(attempt.targetShareId), attempt.targetShareId)} state={hopState(event, attempt, attempt === final)}
        status={attempt.outcome === "response" ? attempt.statusCode : undefined} />
    </React.Fragment>)}
    {showNote ? <span className={cn("min-w-0 text-xs [overflow-wrap:anywhere]", event.answerEnd === "client_left" ? "text-slate-500" : "text-rose-700")}>
      {final?.outcome !== "response" && statusCode ? `${statusCode} ` : ""}
      {final ? attemptNote(event, final, true, byId.get(final.targetShareId), t)
        : event.answerEnd ? t(`gateway.why.answer.${event.answerEnd}`) : t(httpFailureKey(statusCode))}
    </span> : null}
  </>;
}
