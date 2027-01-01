"use client";

import * as React from "react";
import { motion } from "motion/react";
import { ArrowRight, ChevronDown } from "lucide-react";
import Link from "next/link";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES } from "@/lib/model-routing";
import { is2xx, tokenCountNoteKey, trafficAgentInfo, trafficAgentRouted, trafficEnded, wasForwarded } from "@/lib/model-routing-traffic";
import { attemptReason, attemptSeconds, gatewayRefusalKey, httpFailureKey, requestFailed, requestTool, shareDisplayName, type RequestRuleTarget } from "@/lib/model-routing-view";
import type { ModelRouteAttempt, ModelRouteTrafficEvent, ModelRoutingApp, UserModelRoutingShare } from "@/lib/types";
import { cn } from "@/lib/utils";
import { AttemptModel } from "./model-hub-destination";
import { ModelHubLayerLogo } from "./model-hub-tool-list";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export type RequestContext = {
  byId: Map<string, UserModelRoutingShare>;
  protocolLabel: (app: ModelRoutingApp) => string;
  ruleAction: (event: ModelRouteTrafficEvent) => RequestRuleTarget | "market" | null;
  onOpenRule: (target: RequestRuleTarget) => void;
  t: T;
};

export const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const seconds = (ms?: number) => ((ms || 0) / 1000).toFixed(1);

function requestName(event: ModelRouteTrafficEvent, byId: RequestContext["byId"], id: string) {
  const saved = event.shareNames?.[id];
  return shareDisplayName(byId.get(id), typeof saved === "string" && saved ? saved : id);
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

function requestPath({ attempts, targetShareId }: ModelRouteTrafficEvent) {
  // A busy Share can supply the final 429 even when later candidates were skipped.
  const tried = attempts.filter(wasForwarded);
  const target = attempts.find(a => a.targetShareId === targetShareId);
  const forwarded = target && wasForwarded(target) ? target : tried.at(-1);
  const final = target ?? forwarded ?? attempts.at(-1);
  const hops = tried.length ? attempts.filter(a => wasForwarded(a) || a === final) : attempts;
  return { final, hops, answerModel: forwarded?.answerModel };
}

type PathProps = { event: ModelRouteTrafficEvent; path: ReturnType<typeof requestPath> };

function RequestReason({ event, path, byId, protocolLabel, onOpenRule, ruleAction, t }: RequestContext & PathProps) {
  const info = trafficAgentInfo(event);
  const agent = info.agentKey ? AGENT_DISPLAY_NAMES[info.agentKey] : "";
  const layer = info.matchedLayer === "agent" && trafficAgentRouted(info) ? agent : t("gateway.tools.default");
  const countNote = tokenCountNoteKey(event);
  const failed = requestFailed(event);
  const term = "pt-px text-xs text-slate-500";
  const action = ruleAction(event);
  const actionClass = cn("ml-1 rounded text-xs font-medium text-primary hover:underline", focusRing);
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
          {!action ? <span className="ml-1 text-xs text-slate-500">{t("gateway.why.ruleGone")}</span> : null}
        </> : action === "market" ? t("gateway.tools.noneReady")
          : action?.saved ? t("gateway.why.ruleNow")
          : action?.clientId ? null : t(gatewayRefusalKey(event.errorCode))}{" "}
        {action === "market" ? <Link href="/share-market/" className={actionClass}>{t("gateway.noShare.market")}</Link>
          : action ? <button type="button" onClick={() => onOpenRule(action)} className={actionClass}>
              {t(action.clientId ? "gateway.why.openRule" : "gateway.why.setupRule")}
            </button> : null}
        {countNote ? <p className="mt-1.5 text-xs text-slate-600">{t(countNote)}</p> : null}
      </dd>
      {event.attempts.length ? <>
        <dt className={term}>{t("gateway.why.tried")}</dt>
        <dd className="min-w-0"><ol className="grid gap-1.5">
          {event.attempts.map((attempt, index) => {
            const last = attempt === path.final;
            const share = byId.get(attempt.targetShareId);
            return <li key={`${attempt.targetShareId}:${index}`} className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              <Hop name={requestName(event, byId, attempt.targetShareId)} state={hopState(event, attempt, last)} status={attempt.statusCode} />
              <span className={cn("min-w-0 text-xs [overflow-wrap:anywhere]", attempt.reason === "quota" ? "text-amber-800"
                : last && event.answerEnd && event.answerEnd !== "client_left" ? "text-rose-700" : "text-slate-500")}>{attemptNote(event, attempt, last, share, t)}</span>
              <AttemptModel attempt={attempt} failed={last && failed} t={t} />
            </li>;
          })}
        </ol>
        {path.answerModel ? <p className="mt-1.5 text-xs text-slate-500 [overflow-wrap:anywhere]">
          {t("gateway.why.fixedModel", { requested: event.requestedModel, model: path.answerModel })}
          {failed ? ` ${t("gateway.why.fixedModelFailure")}` : null}
        </p> : null}</dd>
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

function RequestPath({ event, path, open, byId, t }: PathProps & {
  open: boolean; byId: RequestContext["byId"]; t: T;
}) {
  if (!event.routeId) return <span className={cn("min-h-[1.375rem] min-w-0 rounded-md border px-1.5 py-0.5 text-[11px] [overflow-wrap:anywhere]", HOP_TONES.bad)}>
    {t(gatewayRefusalKey(event.errorCode))}{event.statusCode ? ` ${event.statusCode}` : ""}
  </span>;

  const { attempts, statusCode } = event;
  const { final, hops } = path;
  const showNote = (!open || !attempts.length) && (event.answerEnd || requestFailed(event));
  return <>
    {hops.map((attempt, index) => <React.Fragment key={attempt.targetShareId}>
      {index ? <><ArrowRight className="size-3 shrink-0 text-slate-400" aria-hidden /><span className="sr-only">{t("modelHub.traffic.then")}</span></> : null}
      <Hop name={requestName(event, byId, attempt.targetShareId)} state={hopState(event, attempt, attempt === final)}
        status={attempt.outcome === "response" ? attempt.statusCode : undefined} />
    </React.Fragment>)}
    {showNote ? <span className={cn("min-w-0 text-xs [overflow-wrap:anywhere]", event.answerEnd === "client_left" ? "text-slate-500" : "text-rose-700")}>
      {final?.outcome !== "response" && statusCode ? `${statusCode} ` : ""}
      {final ? attemptNote(event, final, true, byId.get(final.targetShareId), t)
        : event.answerEnd ? t(`gateway.why.answer.${event.answerEnd}`) : t(httpFailureKey(statusCode))}
    </span> : null}
  </>;
}

export function ModelHubRequestRow({ event, now, open, onToggle, locale, date, context }: {
  event: ModelRouteTrafficEvent; now: number; open: boolean; onToggle: () => void;
  locale: AppLocale; date?: Intl.DateTimeFormat; context: RequestContext;
}) {
  const { byId, t } = context;
  const path = requestPath(event);
  return <motion.li initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={{ duration: 0.3 }} className="min-w-0 border-t border-slate-200">
    <button type="button" aria-expanded={open} onClick={onToggle}
      className={cn("grid min-h-12 w-full min-w-0 grid-cols-[minmax(0,1fr)_auto_1rem] items-center gap-x-3 gap-y-1.5 px-4 py-2.5 text-left transition-colors duration-150 hover:bg-slate-50 sm:py-1.5",
        date ? "sm:grid-cols-[7.5rem_7rem_minmax(0,10rem)_minmax(0,1fr)_auto_1rem]" : "sm:grid-cols-[4.25rem_8rem_minmax(0,12rem)_minmax(0,1fr)_auto_1rem]",
        focusRing, open && "bg-slate-50")}>
      <time dateTime={event.startedAt} className={cn("font-mono text-xs tabular-nums text-slate-500", date ? "max-sm:col-span-3" : "max-sm:hidden")}>
        {date ? date.format(new Date(event.startedAt)) : new Date(event.startedAt).toLocaleTimeString(locale, { hour12: false })}
      </time>
      <ToolCell event={event} t={t} />
      <span className="grid min-w-0 max-sm:order-4 max-sm:col-span-3">
        <span className="truncate font-mono text-xs text-slate-900" title={event.requestedModel}>{event.requestedModel}</span>
        {path.answerModel ? <span className="truncate text-[11px] text-slate-500" title={path.answerModel}>
          {t("gateway.requests.used")} <span className="font-mono">{path.answerModel}</span>
        </span> : null}
      </span>
      <span className="flex min-w-0 flex-wrap items-center gap-1 max-sm:order-5 max-sm:col-span-3">
        <RequestPath event={event} path={path} open={open} byId={byId} t={t} />
      </span>
      <span className="flex items-center justify-self-end"><RequestTime event={event} now={now} t={t} /></span>
      <ChevronDown aria-hidden className={cn("size-4 text-slate-400 transition-transform duration-200", open && "rotate-180")} />
    </button>
    {open ? <div className="bg-slate-50"><RequestReason event={event} path={path} {...context} /></div> : null}
  </motion.li>;
}
