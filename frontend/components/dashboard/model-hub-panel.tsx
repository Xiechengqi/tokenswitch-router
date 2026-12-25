"use client";

// The gateway page: tools on the left, the rules of the selected tool on the
// right, and the request log as a second view. This file lays the parts out and
// turns their actions into draft commands.
import * as React from "react";
import { Button, toast } from "@heroui/react";
import { ChevronLeft, Copy, Eye, EyeOff, ListTree, Loader2, Play, Plug, Plus, RotateCcw, Activity } from "lucide-react";
import Link from "next/link";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import {
  DEFAULT_MODEL_ROUTING_LAYER, MAX_TOTAL_MODEL_ROUTES, MAX_USER_MODEL_ROUTES, MODEL_ROUTING_PROTOCOLS, defaultModelRoutingProtocol,
  draftAgentLayers, isModelRoutingLayer, isWildcardModel, layerModelRoutes, modelRouteTargets, modelRoutesDraftFingerprint, sharesForProtocol,
  supportedRoutingLayers, totalModelRouteCount, type DraftModelRoute, type ModelRoutingLayer, type ModelRoutingProtocol,
} from "@/lib/model-routing";
import { routingDrafts } from "@/lib/model-routing-session";
import { routeShareTraffic, trafficEnded } from "@/lib/model-routing-traffic";
import {
  copyRulesForLayer, findRuleLayer, firstRoutingProblem, protocolOutlet, requestHadFailure, requestTool, requestedModelSuggestions,
  routeTargetViews, routingEdits, ruleProblem, shareDisplayName, suggestedRouteTargets, visibleLayerProtocols,
  type ProtocolOutlet, type RoutingDraft, type RoutingEdit,
} from "@/lib/model-routing-view";
import type { ModelRoutingApp } from "@/lib/types";
import { useModelRoutingTraffic } from "@/lib/use-model-routing-traffic";
import { usePersistentState } from "@/lib/use-persistent-state";
import { cn } from "@/lib/utils";
import { ModelHubAddShare } from "./model-hub-add-share";
import { ModelHubConnectDrawer } from "./model-hub-connect-drawer";
import type { ModelRoutingController } from "./model-hub-controller";
import { ModelHubRequests } from "./model-hub-requests";
import { ModelHubRuleEditor, modelRouteEditorId } from "./model-hub-rule-editor";
import { ModelHubSaveBar } from "./model-hub-save-bar";
import { targetReason, type QueueAction } from "./model-hub-share-queue";
import { ModelHubTestDrawer } from "./model-hub-test-drawer";
import { ModelHubLayerLogo, ModelHubToolList, modelHubLayerName, type ToolRequestStats } from "./model-hub-tool-list";

type T = ReturnType<typeof useLocaleText>["t"];
type View = "routes" | "requests";
const PROTOCOL_KEYS: Record<ModelRoutingProtocol, MessageKey> = {
  claude: "modelHub.protocol.claude", codex: "modelHub.protocol.codex", gemini: "modelHub.protocol.gemini",
};
const isProtocol = (app: unknown): app is ModelRoutingProtocol => MODEL_ROUTING_PROTOCOLS.includes(app as ModelRoutingProtocol);
const newRuleId = () => `new:${crypto.randomUUID()}`;
const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const chip = (on: boolean) => cn("inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors duration-200 pointer-coarse:h-11", focusRing,
  on ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900");
const emptyBox = "grid justify-items-center gap-3 rounded-lg border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500";

/** `#requests` keeps the request log reachable by link and across reloads. */
function useGatewayView() {
  const [view, setView] = React.useState<View>("routes");
  React.useEffect(() => {
    const read = () => setView(window.location.hash === "#requests" ? "requests" : "routes");
    read();
    window.addEventListener("hashchange", read);
    return () => window.removeEventListener("hashchange", read);
  }, []);
  const show = React.useCallback((next: View) => {
    setView(next);
    const { pathname, search } = window.location;
    window.history.replaceState(window.history.state, "", `${pathname}${search}${next === "requests" ? "#requests" : ""}`);
  }, []);
  return [view, show] as const;
}

export function ModelHubPanel({ controller, focusRequest = 0, focusProtocol = null }: {
  controller: ModelRoutingController;
  /** Bumped by each deep link so the same protocol can be focused again. */
  focusRequest?: number;
  focusProtocol?: ModelRoutingProtocol | null;
}) {
  const { locale, t } = useLocaleText();
  const { profile, routes, agentLayers } = controller;
  const [view, showView] = useGatewayView();
  const [savedProtocol, setSavedProtocol] = usePersistentState<ModelRoutingProtocol | null>("tokenswitch_router_model_hub_protocol_v1", null);
  const [savedLayer, setSavedLayer] = usePersistentState<ModelRoutingLayer>("tokenswitch_router_model_hub_layer_v1", DEFAULT_MODEL_ROUTING_LAYER);
  /** Phones show either the tool list or one tool. */
  const [detail, setDetail] = React.useState(false);
  const [openRules, setOpenRules] = React.useState<Record<string, boolean>>({});
  /** A rule the save bar led to; its problem shows even while the name is empty. */
  const [flagged, setFlagged] = React.useState("");
  const [drawer, setDrawer] = React.useState<"connect" | "test" | null>(null);
  const [confirm, setConfirm] = React.useState<"reset" | "reload" | null>(null);
  const [testModels, setTestModels] = React.useState<Record<string, string>>({});
  /** Own rules a tool had before it went back to the default ones. */
  const ownRules = React.useRef(new Map<string, DraftModelRoute[]>());

  const draft = React.useMemo<RoutingDraft>(() => ({ routes, agentLayers }), [routes, agentLayers]);
  const saved = React.useMemo<RoutingDraft>(() => ({
    routes: profile ? routingDrafts(profile) : [], agentLayers: profile ? draftAgentLayers(profile) : null,
  }), [profile]);
  // Agent layers exist only when the Router returned them; without them the
  // page is the default rules alone.
  const layered = !!agentLayers && !!profile?.agentLayers;
  const layers = React.useMemo<ModelRoutingLayer[]>(() => layered ? supportedRoutingLayers(agentLayers) : [DEFAULT_MODEL_ROUTING_LAYER], [layered, agentLayers]);
  const layer = isModelRoutingLayer(savedLayer) && layers.includes(savedLayer) ? savedLayer : DEFAULT_MODEL_ROUTING_LAYER;
  const agentKey = layer === DEFAULT_MODEL_ROUTING_LAYER ? null : layer;
  const protocols = visibleLayerProtocols(draft, layer);
  const wanted = isProtocol(savedProtocol) ? savedProtocol : profile ? defaultModelRoutingProtocol(routes, profile.eligibleShares) : "codex";
  const app = protocols.includes(wanted) ? wanted : protocols[0];
  const protocolLabel = (value: ModelRoutingApp) => isProtocol(value) ? t(PROTOCOL_KEYS[value]) : value;

  // A deep link adds a default rule, so show where it went.
  React.useEffect(() => {
    if (!focusRequest || !focusProtocol) return;
    setSavedLayer(DEFAULT_MODEL_ROUTING_LAYER);
    setSavedProtocol(focusProtocol);
    setDetail(true);
    showView("routes");
  }, [focusRequest, focusProtocol, setSavedLayer, setSavedProtocol, showView]);

  const { traffic, status: trafficStatus } = useModelRoutingTraffic(!!profile, controller.actorKey);
  const events = traffic.events;
  const requestStats = React.useMemo(() => {
    const stats: Partial<Record<ModelRoutingLayer, ToolRequestStats>> = {};
    for (const event of events) {
      const entry = stats[requestTool(event) || DEFAULT_MODEL_ROUTING_LAYER] ??= { count: 0, live: false };
      entry.count++;
      entry.live ||= !trafficEnded(event);
    }
    return stats;
  }, [events]);
  const troubled = React.useMemo(() => events.filter(requestHadFailure).length, [events]);

  const busy = controller.busy || controller.loading;
  const edits = React.useMemo(() => routingEdits(saved, draft), [saved, draft]);
  const problem = React.useMemo(() => firstRoutingProblem(draft), [draft]);
  const outlets = (target: ModelRoutingLayer) => visibleLayerProtocols(draft, target).map(item => protocolOutlet(profile, draft, target, item));
  const outlet = protocolOutlet(profile, draft, layer, app);
  const layerRoutes = layerModelRoutes(routes, agentLayers, layer);
  const full = layerRoutes.length >= MAX_USER_MODEL_ROUTES || totalModelRouteCount(routes, agentLayers) >= MAX_TOTAL_MODEL_ROUTES;
  const suggested = suggestedRouteTargets(profile, app);
  const editLayer = layered ? { layer } : {};
  const maskedToken = controller.rawToken
    ? `${controller.rawToken.slice(0, 8)}${"•".repeat(8)}${controller.rawToken.slice(-4)}`
    : controller.token?.prefix ? `${controller.token.prefix}${"•".repeat(8)}` : "-";
  const nameOf = (id: string) => shareDisplayName(profile?.eligibleShares.find(share => share.shareId === id), id);

  const copy = async (value: string) => {
    if (!value) return;
    try {
      await navigator.clipboard.writeText(value);
      toast.success(t("common.copySuccess"));
    } catch {
      toast.danger(t("common.copyFailed"));
    }
  };
  const selectTool = (next: ModelRoutingLayer) => {
    setSavedLayer(next);
    setDetail(true);
    // On phones the tool replaces the list, so start at its top.
    if (!detail && window.matchMedia("(max-width: 47.99rem)").matches) window.scrollTo(0, 0);
  };
  const openRule = (target: ModelRoutingLayer, protocol: ModelRoutingApp, clientId: string) => {
    setSavedLayer(target);
    if (isProtocol(protocol)) setSavedProtocol(protocol);
    setOpenRules(current => ({ ...current, [clientId]: true }));
    setDetail(true);
    showView("routes");
    const focus = (tries: number) => {
      const node = document.getElementById(modelRouteEditorId(clientId));
      if (!node) { if (tries) requestAnimationFrame(() => focus(tries - 1)); return; }
      node.scrollIntoView({ block: "center" });
      node.focus({ preventScroll: true });
    };
    requestAnimationFrame(() => focus(3));
  };
  const followDefault = () => {
    ownRules.current.set(`${layer}:${app}`, layerRoutes.filter(route => route.appType === app));
    controller.replaceProtocol(app, [], layer);
  };
  const useOwnRules = () => {
    const before = ownRules.current.get(`${layer}:${app}`)
      || layerModelRoutes(saved.routes, saved.agentLayers, layer).filter(route => route.appType === app);
    if (before.length && controller.replaceProtocol(app, before, layer)) { toast.success(t("gateway.source.restored")); return; }
    const copied = copyRulesForLayer(outlet.rules, profile?.eligibleShares || [], newRuleId);
    if (copied.length ? controller.replaceProtocol(app, copied, layer) : suggested.length && controller.setPassthroughTargets(app, suggested, { layer, focus: false })) {
      if (copied.length) toast.success(t("gateway.source.copied"));
    } else toast.danger(t("gateway.source.nothingToCopy"));
  };
  const createDefaults = () => {
    for (const item of MODEL_ROUTING_PROTOCOLS) {
      const ids = suggestedRouteTargets(profile, item);
      if (ids.length) controller.setPassthroughTargets(item, ids, { focus: false });
    }
  };
  const undo = (edit: RoutingEdit) => {
    if (edit.kind !== "rule") {
      controller.replaceProtocol(edit.app, layerModelRoutes(saved.routes, saved.agentLayers, edit.layer).filter(route => route.appType === edit.app), edit.layer);
      return;
    }
    controller.command({
      kind: "restore_change", changeId: edit.change!.changeId, baseRevision: profile!.revision,
      draftFingerprint: modelRoutesDraftFingerprint(layerModelRoutes(routes, agentLayers, edit.layer)),
    }, { focus: false, ...(layered ? { layer: edit.layer } : {}) });
  };
  const save = async () => {
    if (await controller.save()) { setFlagged(""); toast.success(t("gateway.save.saved")); }
  };

  if (!profile) {
    return <section id="model-hub" className="grid min-h-40 place-items-center rounded-xl border border-slate-200 bg-white px-4 py-8 text-sm text-slate-500">
      {controller.error && !controller.loading ? <div className="grid justify-items-center gap-3 text-center">
        <p role="alert" className="text-rose-700">{controller.error}</p>
        <Button size="sm" variant="outline" className="h-9" onPress={() => void controller.load()}>{t("common.reload")}</Button>
      </div> : <span className="inline-flex items-center gap-2"><Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />{t("common.loading")}</span>}
    </section>;
  }

  const inherited = outlet.inherited;
  // The default rules serve every tool; under one tool only its requests count.
  const ownEvents = inherited ? events.filter(event => requestTool(event) === layer) : events;
  const exact = outlet.rules.filter(rule => rule !== outlet.wildcard);
  const ruleCard = (rule: DraftModelRoute) => {
    const fallback = rule === outlet.wildcard;
    const model = rule.requestedModel.trim();
    const wrong = inherited ? null : ruleProblem(rule, layerRoutes);
    // An untouched new rule is not an error yet.
    const shown = wrong && (model || flagged === rule.clientId) ? wrong : null;
    const live = trafficStatus === "ready" ? ownEvents.filter(event => event.routeId === rule.clientId) : [];
    const answering = new Set(live.filter(event => !trafficEnded(event)).flatMap(event => {
      const last = event.attempts.at(-1);
      return last?.outcome === "response" ? [last.targetShareId] : [];
    }));
    const open = openRules[rule.clientId] ?? (fallback || outlet.rules.length === 1 || rule.clientId.startsWith("new:") || !!shown);
    const act = (action: QueueAction) => !!controller.command({ ...action, clientId: rule.clientId }, { focus: false, ...editLayer })?.changed;
    const ids = sharesForProtocol(profile.eligibleShares, app).map(share => share.shareId);
    const targets = routeTargetViews(profile, rule);
    return <ModelHubRuleEditor key={rule.clientId} route={rule} fallback={fallback} appLabel={protocolLabel(app)} targets={targets}
      open={open} onToggle={() => setOpenRules(current => ({ ...current, [rule.clientId]: !open }))}
      readOnly={inherited} disabled={busy} problem={shown}
      traffic={live.length ? routeShareTraffic(live, rule.clientId, Date.now()) : undefined} answering={answering}
      suggestions={fallback || inherited ? [] : requestedModelSuggestions(events, draft, app, layerRoutes.filter(other => other.appType === app).map(other => other.requestedModel))}
      addShare={<ModelHubAddShare isDisabled={busy} app={app} model={model} keepLast={fallback} onAction={act} selected={modelRouteTargets(rule)}
        options={ids.length ? routeTargetViews(profile, { ...rule, targetShareId: ids[0], candidates: ids.slice(1) }) : []} />}
      onAction={act}
      onStrategy={strategy => controller.command({ kind: "set_strategy", clientId: rule.clientId, strategy }, { focus: false, ...editLayer })}
      // A lone `*` is the "all other models" rule, which has its own card.
      onModel={value => { if (!isWildcardModel(value)) controller.command({ kind: "set_model", clientId: rule.clientId, value }, { focus: false, ...editLayer }); }}
      onRemove={() => controller.removeRoute(rule.clientId, layered ? layer : undefined)} locale={locale} t={t} />;
  };

  const noShares = !profile.eligibleShares.length;
  const nothingYet = !routes.length && !agentKey;
  const detection = profile.agentDetection?.mode || null;
  const modelIdeas = requestedModelSuggestions(agentKey ? events.filter(event => requestTool(event) === agentKey) : events, draft, app, [], 4);
  const testKey = `${layer}:${app}`;
  const testModel = testModels[testKey] ?? modelIdeas[0] ?? "";

  const editor = (
    <div className={cn("grid min-w-0 content-start gap-[1.125rem] p-5 max-sm:p-3.5", layers.length > 1 && !detail && "max-md:hidden")}>
      <header className="flex min-w-0 flex-wrap items-center gap-3">
        {layers.length > 1 ? <button type="button" onClick={() => setDetail(false)} aria-label={t("gateway.tools.back")}
          className={cn("inline-flex size-11 shrink-0 items-center justify-center rounded-lg text-slate-600 hover:bg-slate-100 md:hidden", focusRing)}>
          <ChevronLeft className="size-5" aria-hidden />
        </button> : null}
        <ModelHubLayerLogo layer={layer} />
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-lg font-semibold leading-snug tracking-[-0.01em] text-slate-900">{modelHubLayerName(layer, t)}</h2>
          <p className="text-[13px] leading-5 text-slate-600"><OutletSentence outlet={outlet} t={t} /></p>
        </div>
        <div className="flex gap-2 max-sm:w-full max-sm:[&>*]:flex-1">
          {agentKey ? <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" onPress={() => setDrawer("connect")}>
            <Plug className="size-4" aria-hidden />{t("gateway.connect.open")}</Button> : null}
          <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" onPress={() => setDrawer("test")}>
            <Play className="size-4" aria-hidden />{t("gateway.test.open")}</Button>
        </div>
      </header>

      {agentKey && detection && detection !== "route" ? <p role="note" className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs text-amber-800">
        {t(detection === "off" ? "modelHub.agent.detection.off" : "modelHub.agent.detection.observe")}</p> : null}

      {noShares && !layerRoutes.length ? <div className={emptyBox}>
        <strong className="font-semibold text-slate-900">{t("gateway.noShare.title")}</strong>
        <p className="max-w-md">{t("gateway.noShare.description")}</p>
        <div className="flex flex-wrap justify-center gap-2">
          <LinkButton href="/share-market/">{t("gateway.noShare.market")}</LinkButton>
          <LinkButton href="/clients/?tab=mine" quiet>{t("gateway.noShare.client")}</LinkButton>
        </div>
      </div> : nothingYet ? <div className={emptyBox}>
        <strong className="font-semibold text-slate-900">{t("gateway.start.title")}</strong>
        <p className="max-w-md">{t("gateway.start.description")}</p>
        <ul className="grid min-w-0 gap-2 text-left text-[13px] text-slate-700">
          {MODEL_ROUTING_PROTOCOLS.map(item => ({ item, ids: suggestedRouteTargets(profile, item) })).filter(({ ids }) => ids.length).map(({ item, ids }) =>
            <li key={item} className="grid min-w-0 grid-cols-[5.5rem_minmax(0,1fr)] gap-2">
              <span className="text-slate-500">{protocolLabel(item)}</span>
              <span className="min-w-0 font-mono [overflow-wrap:anywhere]">{ids.map(nameOf).join(" › ")}</span>
            </li>)}
        </ul>
        <Button variant="primary" size="sm" className="h-9 pointer-coarse:h-11" isDisabled={busy || !MODEL_ROUTING_PROTOCOLS.some(item => suggestedRouteTargets(profile, item).length)}
          onPress={createDefaults}>{t("gateway.start.action")}</Button>
        <p className="text-xs">{t("gateway.start.hint")}</p>
      </div> : <>
        {protocols.length > 1 ? <div role="tablist" aria-label={t("gateway.protocols")} className="flex min-w-0 flex-wrap items-center gap-1.5">
          {protocols.map(item => {
            const on = item === app;
            const state = protocolOutlet(profile, draft, layer, item);
            const bad = state.wildcard && !state.ready;
            return <button key={item} type="button" role="tab" aria-selected={on} className={chip(on)} onClick={() => setSavedProtocol(item)}>
              <ShareAppLogo app={item} size={14} />{protocolLabel(item)}
              {agentKey && !state.inherited ? <span className={cn("text-[11px] font-normal", on ? "text-sky-700" : "text-slate-500")}>{t("gateway.protocol.own")}</span> : null}
              {bad ? <span className="model-route-dot bg-rose-500"><span className="sr-only">{t("gateway.tools.noneReady")}</span></span> : null}
            </button>;
          })}
        </div> : null}

        {agentKey ? <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
          <div role="group" aria-label={t("gateway.source.label")} className="inline-flex rounded-lg bg-slate-100 p-[3px]">
            {([true, false] as const).map(follow => <button key={String(follow)} type="button" aria-pressed={inherited === follow} disabled={busy}
              onClick={() => { if (inherited !== follow) (follow ? followDefault : useOwnRules)(); }}
              className={cn("h-[1.875rem] rounded-md px-3 text-xs transition-colors duration-200 disabled:cursor-not-allowed pointer-coarse:h-10", focusRing,
                inherited === follow ? "bg-white font-semibold text-slate-900 shadow-sm" : "font-medium text-slate-600 hover:text-slate-900")}>
              {t(follow ? "gateway.source.inherit" : "gateway.source.own")}
            </button>)}
          </div>
          {inherited ? <button type="button" onClick={() => { setSavedLayer(DEFAULT_MODEL_ROUTING_LAYER); setSavedProtocol(app); }}
            className={cn("rounded text-xs font-medium text-primary hover:underline pointer-coarse:min-h-11", focusRing)}>{t("gateway.source.editDefault")}</button> : null}
        </div> : null}

        <div className="grid min-w-0 gap-3">
          {outlet.rules.length && !outlet.wildcard ? <div role="note" className="flex min-w-0 flex-wrap items-center gap-2 rounded-lg border border-amber-300 bg-amber-50 py-2 pl-3 pr-2 text-xs text-amber-800">
            <span className="min-w-0 flex-1 basis-56">{t(agentKey && !inherited ? "gateway.rule.missingOthersOwn" : "gateway.rule.missingOthers")}</span>
            {inherited ? null : <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" isDisabled={busy || full || !suggested.length}
              onPress={() => controller.setPassthroughTargets(app, suggested, { focus: false, ...editLayer })}>{t("gateway.rule.setOthers")}</Button>}
          </div> : null}
          {exact.map(ruleCard)}
          {outlet.wildcard ? ruleCard(outlet.wildcard) : null}
          {outlet.rules.length ? null : <div className={emptyBox}>
            <p>{t(suggested.length ? "gateway.rule.emptyProtocol" : "gateway.rule.noShares", { protocol: protocolLabel(app) })}</p>
            {suggested.length && !inherited ? <Button size="sm" variant="primary" className="h-9 pointer-coarse:h-11" isDisabled={busy || full}
              onPress={() => controller.setPassthroughTargets(app, suggested, { focus: false, ...editLayer })}>{t("gateway.rule.set")}</Button> : null}
          </div>}
        </div>

        {inherited || !outlet.rules.length ? null : <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1">
          <Button size="sm" variant="ghost" className="-ml-2 h-9 pointer-coarse:h-11" isDisabled={busy || full || !suggested.length} data-add-model-route
            onPress={() => controller.addExactRoute(app, suggested[0], layered ? layer : undefined)}>
            <Plus className="size-4" aria-hidden />{t("gateway.rule.addExact")}</Button>
          <p className="text-xs text-slate-500">{full ? t(layerRoutes.length >= MAX_USER_MODEL_ROUTES ? "modelHub.validationTooMany" : "modelHub.agent.validation.tooManyTotal") : t("gateway.rule.addExactHint")}</p>
        </div>}
      </>}
    </div>
  );

  const iconAction = cn("inline-flex size-8 shrink-0 items-center justify-center rounded-md text-slate-500 transition-colors duration-200 hover:bg-slate-100 hover:text-slate-900 disabled:pointer-events-none disabled:opacity-40 pointer-coarse:size-11", focusRing);
  const field = "flex h-9 min-w-0 items-center gap-1 rounded-lg border border-slate-300 bg-white pl-2.5 pr-0.5 pointer-coarse:h-11";
  return (
    <section id="model-hub" aria-busy={busy || undefined} className={cn("grid min-w-0 gap-4", controller.dirty && "pb-24 max-sm:pb-36")}>
      <div className="grid min-w-0 gap-2 md:grid-cols-[auto_minmax(0,1fr)_minmax(0,1fr)] md:gap-3">
        <div role="group" aria-label={t("gateway.view.label")} className="flex gap-1 max-md:[&>*]:flex-1 max-md:[&>*]:justify-center">
          <button type="button" aria-pressed={view === "routes"} className={chip(view === "routes")} onClick={() => showView("routes")}>
            <ListTree className="size-4" aria-hidden />{t("gateway.view.routes")}
          </button>
          <button type="button" aria-pressed={view === "requests"} className={chip(view === "requests")} onClick={() => showView("requests")}>
            <Activity className="size-4" aria-hidden />{t("gateway.view.requests")}
            {events.length ? <span className={cn("tabular-nums", view === "requests" ? "text-sky-600" : "text-slate-400")}>{events.length}</span> : null}
            {troubled ? <span className="model-route-dot bg-amber-500" title={t("gateway.view.trouble", { count: troubled })}><span className="sr-only">{t("gateway.view.trouble", { count: troubled })}</span></span> : null}
          </button>
        </div>
        <div className={cn(field, detail && view === "routes" && "max-md:hidden")}>
          <span className="shrink-0 text-xs text-slate-500">{t("gateway.endpoint")}</span>
          <code className="min-w-0 flex-1 truncate pl-1 font-mono text-xs text-slate-900" title={profile.apiBaseUrl}>{profile.apiBaseUrl || "-"}</code>
          <button type="button" className={iconAction} title={t("gateway.copyEndpoint")} aria-label={t("gateway.copyEndpoint")} onClick={() => void copy(profile.apiBaseUrl)}>
            <Copy className="size-3.5" aria-hidden />
          </button>
        </div>
        <div className={cn(field, detail && view === "routes" && "max-md:hidden")}>
          <span className="shrink-0 text-xs text-slate-500">{t("gateway.key")}</span>
          <code className="min-w-0 flex-1 truncate pl-1 font-mono text-xs text-slate-900">{controller.showToken && controller.rawToken ? controller.rawToken : maskedToken}</code>
          <button type="button" disabled={!controller.rawToken} className={iconAction} aria-label={t(controller.showToken ? "account.apiKeys.hideToken" : "account.apiKeys.showToken")}
            title={t(controller.showToken ? "account.apiKeys.hideToken" : "account.apiKeys.showToken")} onClick={() => controller.setShowToken(value => !value)}>
            {controller.showToken ? <EyeOff className="size-3.5" aria-hidden /> : <Eye className="size-3.5" aria-hidden />}
          </button>
          <button type="button" disabled={!controller.rawToken} className={iconAction} title={t("gateway.copyKey")} aria-label={t("gateway.copyKey")} onClick={() => void copy(controller.rawToken)}>
            <Copy className="size-3.5" aria-hidden />
          </button>
          <button type="button" disabled={busy} className={iconAction} title={t("account.apiKeys.reset")} aria-label={t("account.apiKeys.reset")} onClick={() => setConfirm("reset")}>
            <RotateCcw className="size-3.5" aria-hidden />
          </button>
        </div>
      </div>

      {/* With unsaved edits the save bar shows the error, next to its button. */}
      {controller.error && !edits.length ? <p role="alert" className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2.5 text-sm text-rose-700">{controller.error}</p> : null}
      {controller.refreshError ? <div role="status" className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-white py-1.5 pl-3 pr-1.5 text-xs text-slate-600">
        <span className="min-w-0 flex-1">{t("modelHub.refreshFailed")}</span>
        <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" isDisabled={busy} onPress={() => void controller.refresh()}>{t("common.reload")}</Button>
      </div> : null}

      {view === "requests" ? <ModelHubRequests key={controller.actorKey} events={events} shares={profile.eligibleShares} status={trafficStatus} captureUntil={profile.agentCapture?.until ?? null}
        protocolLabel={protocolLabel} ruleExists={id => !!findRuleLayer(draft, id)} onOpenRule={id => {
          const found = findRuleLayer(draft, id);
          if (found) openRule(found.layer, found.route.appType, id);
        }} locale={locale} t={t} />
        : <div className={cn("grid min-w-0 rounded-xl border border-slate-200 bg-white shadow-sm", layers.length > 1 && "md:grid-cols-[17rem_minmax(0,1fr)] xl:grid-cols-[19rem_minmax(0,1fr)]")}>
          {layers.length > 1 ? <div className={cn("min-w-0 border-slate-200 md:border-r", detail && "max-md:hidden")}>
            <ModelHubToolList layers={layers} value={layer} outlets={outlets} requests={trafficStatus === "ready" ? requestStats : {}} onSelect={selectTool} t={t} />
          </div> : null}
          {editor}
        </div>}

      {edits.length ? <ModelHubSaveBar edits={edits} problem={problem} error={controller.error} conflict={controller.conflict} busy={busy}
        protocolLabel={protocolLabel} shareName={nameOf} onUndo={undo} onUndoAll={() => controller.conflict ? setConfirm("reload") : void controller.revert()}
        onSave={() => void save()} onReload={() => setConfirm("reload")}
        onFix={item => { setFlagged(item.clientId); openRule(item.layer, item.app, item.clientId); }} /> : null}

      {agentKey ? <ModelHubConnectDrawer open={drawer === "connect"} onOpenChange={open => setDrawer(open ? "connect" : null)} agentKey={agentKey} app={app}
        apiBaseUrl={profile.apiBaseUrl} rawToken={controller.rawToken} maskedToken={maskedToken} model={modelIdeas[0] || ""}
        requests={trafficStatus === "ready" ? requestStats[agentKey]?.count || 0 : null} onCopy={value => void copy(value)} /> : null}
      <ModelHubTestDrawer open={drawer === "test"} onOpenChange={open => setDrawer(open ? "test" : null)} actorKey={controller.actorKey}
        app={app} protocol={protocolLabel(app)} layer={layer} profile={profile} blocked={controller.conflict} disabled={busy} unsaved={!!edits.length}
        model={testModel} suggestions={modelIdeas} onModel={value => setTestModels(current => ({ ...current, [testKey]: value }))}
        onComplete={controller.refresh} onCopy={value => void copy(value)} />

      <ConfirmAlertDialog open={confirm === "reset"} title={t("account.apiKeys.resetConfirmTitle")} description={t("modelHub.resetKeyImpact")}
        confirmLabel={t("account.apiKeys.resetConfirmAction")} cancelLabel={t("common.cancel")} tone="danger" busy={controller.busy}
        onConfirm={() => void controller.resetToken().then(reset => reset && setConfirm(null))}
        onOpenChange={open => !controller.busy && setConfirm(open ? "reset" : null)} />
      <ConfirmAlertDialog open={confirm === "reload"} title={t("modelHub.unsavedTitle")} description={t("modelHub.reloadDiscardDescription")}
        confirmLabel={t("common.reload")} cancelLabel={t("common.cancel")} tone="warning" busy={busy}
        onConfirm={() => void controller.discardChanges().then(loaded => loaded && setConfirm(null))}
        onOpenChange={open => setConfirm(open ? "reload" : null)} />
    </section>
  );
}

function LinkButton({ href, quiet = false, children }: { href: string; quiet?: boolean; children: React.ReactNode }) {
  return <Link href={href} className={cn("inline-flex h-9 items-center rounded-lg border px-3 text-[13px] font-medium text-slate-900 transition-colors duration-200 hover:bg-slate-50 pointer-coarse:h-11", focusRing,
    quiet ? "border-slate-200" : "border-slate-300 bg-white shadow-sm hover:border-slate-400")}>{children}</Link>;
}

/** Where requests go right now, as one sentence with the Share name in bold. */
function OutletSentence({ outlet, t }: { outlet: ProtocolOutlet; t: T }) {
  const { rules, wildcard, targets, current, balanced, ready } = outlet;
  if (!rules.length) return t("gateway.now.noRules");
  if (!wildcard) return t("gateway.now.exactOnly");
  if (!current) return t("gateway.now.noneReady");
  if (balanced && targets.length > 1) return t("gateway.now.balanced", { count: ready });
  const first = targets[0];
  const mark = "\u0000";
  const text = current !== first
    ? t("gateway.now.fallback", { name: mark, first: shareDisplayName(first.share, first.shareId), reason: targetReason(first, t) })
    : t(targets.length > 1 ? "gateway.now.withBackup" : "gateway.now.single", { name: mark });
  const [before, after] = text.split(mark);
  return <>{before}<strong className="font-mono font-semibold text-slate-900">{shareDisplayName(current.share, current.shareId)}</strong>{after}</>;
}
