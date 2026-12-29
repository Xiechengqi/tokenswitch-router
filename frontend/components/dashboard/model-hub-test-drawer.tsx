"use client";

// Tests the tool open in the gateway against the saved rules. "See where it
// goes" sends nothing; the other button sends one real request. No automatic
// requests or retries.
import * as React from "react";
import { Button, Drawer } from "@heroui/react";
import { Loader2, Play, Route } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { resolveUserModelRouting, testUserModelRouting } from "@/lib/api";
import type { MessageKey } from "@/lib/i18n";
import {
  DEFAULT_MODEL_ROUTING_LAYER, buildUnifiedModelCurl, isWildcardModel, modelRoutingErrorMessageKey, type ModelRoutingLayer,
} from "@/lib/model-routing";
import { ModelRoutingTestSession } from "@/lib/model-routing-test-session";
import { attemptReason, shareDisplayName } from "@/lib/model-routing-view";
import type { AgentKey, ModelRoutingApp, ModelRoutingResolveResponse, UserModelRoutingResponse } from "@/lib/types";
import { cn } from "@/lib/utils";
import { ModelHubLayerLogo, modelHubLayerName } from "./model-hub-tool-list";

type Translate = ReturnType<typeof useLocaleText>["t"];
type ResolveState = { running: boolean; result: ModelRoutingResolveResponse | null; error: string };
const RESOLVE_IDLE: ResolveState = { running: false, result: null, error: "" };
const summaryClass = "min-h-9 cursor-pointer py-2 text-xs font-medium text-slate-600 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const preClass = "max-h-80 max-w-full overflow-auto whitespace-pre-wrap break-all rounded-lg border border-slate-300 bg-slate-50 p-3 font-mono text-xs leading-5";

function errorText(cause: unknown, t: Translate) {
  const error = cause as { code?: string; details?: Record<string, unknown> } | null;
  const key = modelRoutingErrorMessageKey(error?.code, error?.details);
  return key ? t(key) : cause instanceof Error ? cause.message : String(cause);
}

export function ModelHubTestDrawer({ open, onOpenChange, actorKey, app, protocol, profile, blocked, disabled, unsaved, model, suggestions, onModel, onComplete, onCopy, layer }: {
  open: boolean; onOpenChange: (open: boolean) => void; actorKey: string;
  app: ModelRoutingApp; protocol: string; layer: ModelRoutingLayer;
  profile: UserModelRoutingResponse | null;
  /** The saved rules changed elsewhere, so there is nothing trustworthy to test. */
  blocked: boolean; disabled: boolean; unsaved: boolean;
  model: string; suggestions: string[]; onModel: (model: string) => void;
  onComplete: () => Promise<void>; onCopy: (value: string) => void;
}) {
  const { t } = useLocaleText();
  // The Agent is sent only to Routers that return `agentLayers`.
  const layered = !!profile?.agentLayers;
  const agentKey: AgentKey | null = layered && layer !== DEFAULT_MODEL_ROUTING_LAYER ? layer : null;
  const [resolve, setResolve] = React.useState<ResolveState>(RESOLVE_IDLE);
  const resolveSequence = React.useRef(0);
  const clearResolve = React.useCallback(() => { resolveSequence.current++; setResolve(RESOLVE_IDLE); }, []);
  const session = React.useMemo(() => new ModelRoutingTestSession(testUserModelRouting), [actorKey]);
  const state = React.useSyncExternalStore(session.subscribe, session.getSnapshot, session.getSnapshot);
  const supportsDiagnostic = !!profile?.testCapabilities?.savedRoute && !!profile.testCapabilities.revisionCheck;
  // Routers without rule diagnostics can only test a rule's first Share.
  const mode = supportsDiagnostic ? "saved_route" : "primary";
  React.useEffect(() => { session.start(); return () => session.stop(); }, [session]);
  React.useEffect(() => {
    session.invalidate();
    clearResolve();
  }, [session, clearResolve, app, model, mode, profile?.revision, blocked, open, agentKey]);
  const running = state.running || resolve.running;
  const ready = !!profile && !blocked && !disabled && !!model.trim() && !isWildcardModel(model);
  const runResolve = async () => {
    session.invalidate();
    const sequence = ++resolveSequence.current;
    setResolve({ running: true, result: null, error: "" });
    try {
      const result = await resolveUserModelRouting({ agentKey, appType: app, model: model.trim() });
      if (sequence === resolveSequence.current) setResolve({ running: false, result, error: "" });
    } catch (error) {
      if (sequence === resolveSequence.current) setResolve({ running: false, result: null, error: errorText(error, t) });
    }
  };
  const runRequest = () => {
    if (!profile) return;
    clearResolve();
    void session.run(profile, app, model, mode, agentKey).then(onComplete);
  };
  const curl = buildUnifiedModelCurl(profile?.apiBaseUrl || "https://api.example.test", "", { appType: app, requestedModel: model }, agentKey);
  const shareById = (id: string) => profile?.eligibleShares.find(share => share.shareId === id);
  const name = (id: string) => shareDisplayName(shareById(id), id);
  const result = state.result;
  return (
    <Drawer.Backdrop isOpen={open} onOpenChange={onOpenChange}>
      <Drawer.Content placement="right"><Drawer.Dialog className="w-full max-w-xl bg-card text-foreground">
        <Drawer.CloseTrigger />
        <Drawer.Header><Drawer.Heading className="flex items-center gap-2.5 pr-12 text-base">
          <ModelHubLayerLogo layer={layer} />{t("gateway.test.title", { agent: modelHubLayerName(layer, t) })}
          <span className="text-xs font-normal text-slate-500">{protocol}</span>
        </Drawer.Heading></Drawer.Header>
        <Drawer.Body className="grid min-w-0 content-start gap-4 overflow-y-auto pb-6 text-sm">
          {blocked || unsaved ? <p role="status" className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs text-amber-800">
            {t(blocked ? "gateway.test.blocked" : "gateway.test.unsaved")}</p> : null}
          <div className="grid min-w-0 gap-2">
            <label className="grid min-w-0 gap-1.5 text-xs font-medium text-slate-600">{t("modelHub.test.model")}
              <input value={model} disabled={running} autoComplete="off" autoCapitalize="off" spellCheck={false}
                onChange={event => onModel(Array.from(event.target.value).slice(0, 200).join(""))}
                className="h-9 min-w-0 rounded-lg border border-input bg-white px-3 font-mono text-[13px] text-slate-900 hover:border-slate-400 disabled:opacity-50 pointer-coarse:h-11 pointer-coarse:text-base" />
            </label>
            {suggestions.length ? <div className="flex min-w-0 flex-wrap gap-1.5">{suggestions.map(item => {
              const on = item === model.trim();
              return <button key={item} type="button" aria-pressed={on} disabled={running} onClick={() => onModel(item)}
                className={cn("h-7 max-w-full truncate rounded-md px-2 font-mono text-xs transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring pointer-coarse:h-9",
                  on ? "bg-sky-100 text-sky-800" : "bg-slate-100 text-slate-600 hover:bg-slate-200 hover:text-slate-900")}>{item}</button>;
            })}</div> : null}
          </div>
          {/* Pending, not disabled: a disabled button drops focus and Escape stops closing the drawer. */}
          <div className="flex min-w-0 flex-wrap gap-2">
            {layered ? <Button size="sm" variant="primary" className="h-11 sm:h-9" isPending={resolve.running} isDisabled={!ready || state.running} onPress={() => void runResolve()}>
              {resolve.running ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : <Route className="size-4" aria-hidden />}
              {t("gateway.test.resolve")}
            </Button> : null}
            <Button size="sm" variant={layered ? "outline" : "primary"} className="h-11 sm:h-9" isPending={state.running} isDisabled={!ready || resolve.running} onPress={runRequest}>
              {state.running ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : <Play className="size-4" aria-hidden />}
              {t(state.running ? "modelHub.test.running" : "gateway.test.send")}
            </Button>
          </div>
          <p className="text-xs leading-5 text-slate-500">{t(layered ? "gateway.test.hint" : "gateway.test.hintLive")}</p>
          {resolve.error ? <p role="alert" className="text-danger">{resolve.error}</p> : null}
          {resolve.result ? <ResolveResult result={resolve.result} protocol={protocol} name={name} t={t} /> : null}
          {state.error ? <div role="alert" className="grid gap-1 text-danger">
            <p>{state.error === "capability_missing" ? t("modelHub.test.capabilityMissing") : state.error === "snapshot_mismatch" ? t("modelHub.test.snapshotMismatch") : state.error === "invalidated" ? t("modelHub.test.invalidated") : state.error}</p>
            {state.unknown ? <p>{t("modelHub.test.unknown")}</p> : null}
          </div> : null}
          {result ? <div className="grid min-w-0 gap-2 rounded-lg border border-slate-300 p-3.5" role="status">
            <p className={cn("font-semibold tabular-nums", result.success ? "text-emerald-700" : "text-danger")}>
              {result.response ? `HTTP ${result.response.statusCode} · ${t("gateway.requests.seconds", { seconds: (result.durationMs / 1000).toFixed(1) })}` : result.error}</p>
            {layered && result.matchedLayer ? <p className="text-xs text-slate-500">
              {t("gateway.test.usedRules", { layer: modelHubLayerName(result.matchedLayer === "agent" && result.agentKey ? result.agentKey : DEFAULT_MODEL_ROUTING_LAYER, t) })}
            </p> : null}
            {result.bodyState && result.bodyState !== "complete" ? <p className="text-xs text-amber-700">{t(`modelHub.test.body.${result.bodyState}`)}</p> : null}
            {result.attempts?.length ? <ol className="grid gap-1.5" aria-label={t("gateway.why.tried")}>{result.attempts.map((attempt, index, attempts) =>
              <li key={index} className="flex min-w-0 flex-wrap items-baseline gap-x-2 [overflow-wrap:anywhere]">
                <span className="font-mono text-[13px] text-slate-900">{name(attempt.targetShareId)}</span>
                {attempt.statusCode ? <span className="text-xs text-slate-500">HTTP {attempt.statusCode}</span> : null}
                <span className="min-w-0 text-xs text-slate-500">{attemptReason(attempt, index === attempts.length - 1, shareById(attempt.targetShareId), t)}</span>
              </li>)}</ol> : null}
            {result.response ? <details className="min-w-0"><summary className={summaryClass}>{t("modelHub.test.response")}</summary>
              <pre className={preClass}>{result.response.bodyText}</pre></details> : null}
          </div> : null}
          <details className="min-w-0 border-t border-slate-200 pt-1"><summary className={summaryClass}>{t("modelHub.test.curl")}</summary>
            <div className="grid min-w-0 gap-2">
              {agentKey ? <p className="text-xs text-slate-500">{t("modelHub.agent.test.curlHint")}</p> : null}
              <pre className={preClass}>{curl}</pre>
              <Button size="sm" variant="outline" className="h-9 w-fit" onPress={() => onCopy(curl)}>{t("common.copy")}</Button>
            </div>
          </details>
        </Drawer.Body>
      </Drawer.Dialog></Drawer.Content>
    </Drawer.Backdrop>
  );
}

const CANDIDATE_STATUS_KEYS: Record<ModelRoutingResolveResponse["candidates"][number]["status"], MessageKey> = {
  eligible: "modelHub.agent.resolve.status.eligible",
  last_resort: "modelHub.agent.resolve.status.last_resort",
  offline: "modelHub.agent.resolve.status.offline",
  circuit_open: "modelHub.agent.resolve.status.circuit_open",
  missing: "modelHub.agent.resolve.status.missing",
  app_unavailable: "modelHub.agent.resolve.status.app_unavailable",
  unauthorized: "modelHub.agent.resolve.status.unauthorized",
};

/** The saved configuration's answer, with no request sent. */
export function ResolveResult({ result, protocol, name, t }: { result: ModelRoutingResolveResponse; protocol: string; name: (id: string) => string; t: Translate }) {
  const layer = modelHubLayerName(result.matchedLayer === "agent" && result.agentKey ? result.agentKey : DEFAULT_MODEL_ROUTING_LAYER, t);
  const rule = result.matchedWildcard || result.ruleModel === "*" ? t("gateway.rule.others") : result.ruleModel || result.model;
  const errorKey = result.error ? modelRoutingErrorMessageKey(result.error.code, result.error.details) : null;
  const first = result.candidates.find(candidate => candidate.status === "eligible")
    ?? result.candidates.find(candidate => candidate.status === "last_resort");
  return (
    <div className="grid min-w-0 gap-2.5 rounded-lg border border-slate-300 p-3.5" role="status">
      <p className="font-semibold text-slate-900 [overflow-wrap:anywhere]">
        {!result.matched ? t("modelHub.agent.resolve.unmatched") : first ? t("gateway.test.goes", { name: name(first.targetShareId) }) : t("gateway.tools.noneReady")}</p>
      {result.matched ? <p className="text-xs text-slate-500 [overflow-wrap:anywhere]">{layer} › {protocol} › {rule}</p> : null}
      {result.error ? <p className="text-danger">{errorKey ? t(errorKey) : result.error.message || result.error.code}</p> : null}
      {result.candidates.length ? <ol className="grid gap-1.5" aria-label={t("modelHub.agent.resolve.candidates")}>
        {result.candidates.map((candidate, index) => <li key={`${candidate.targetShareId}:${index}`} className="flex min-w-0 flex-wrap items-baseline gap-x-2 [overflow-wrap:anywhere]">
          <span className="w-4 text-xs tabular-nums text-slate-400">{candidate.position + 1}</span>
          <span className="font-mono text-[13px] text-slate-900">{name(candidate.targetShareId)}</span>
          <span className={cn("text-xs", candidate.status === "eligible" ? "text-emerald-700" : "text-slate-500")}>
            {t(CANDIDATE_STATUS_KEYS[candidate.status] || "modelHub.agent.resolve.status.missing")}
            {candidate === first ? ` · ${t("modelHub.agent.resolve.first")}` : ""}
          </span>
        </li>)}
      </ol> : null}
    </div>
  );
}
