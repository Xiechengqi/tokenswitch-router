"use client";

// The gateway page: tools on the left, the rules of the selected tool on the
// right, and the request log as a second view. This file lays the parts out and
// turns their actions into draft commands.
import * as React from "react";
import { Button, toast } from "@heroui/react";
import { ChevronLeft, Copy, History, ListTree, Loader2, Play, Plug, Plus, Activity } from "lucide-react";
import Link from "next/link";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import {
  DEFAULT_MODEL_ROUTING_LAYER, MAX_TOTAL_MODEL_ROUTES, MAX_USER_MODEL_ROUTES, MODEL_ROUTING_PROTOCOLS, defaultModelRoutingProtocol,
  draftAgentLayers, isModelRoutingLayer, isWildcardModel, layerModelRoutes, modelRouteTargets, modelRoutesDraftFingerprint, sharesForProtocol,
  supportedRoutingLayers, totalModelRouteCount, type DraftModelRoute, type GatewayRuleFocus, type ModelRoutingLayer, type ModelRoutingProtocol,
} from "@/lib/model-routing";
import { routingDrafts } from "@/lib/model-routing-session";
import { routeShareTraffic, trafficEnded } from "@/lib/model-routing-traffic";
import {
  DEFAULT_GATEWAY_TOOLS, copyRulesForLayer, firstRoutingProblem, fixedAnswerModel, gatewayToolList, moveGatewayTool, protocolOutlet, requestHadFailure,
  requestRuleAction, requestTool, requestedModelSuggestions, routeTargetViews, routingEdits, ruleProblem, sampleRouteModel, shareDisplayName, suggestedRouteTargets,
  toggleGatewayTool, visibleLayerProtocols,
  type RequestRuleTarget, type RoutingDraft, type RoutingEdit,
} from "@/lib/model-routing-view";
import type { ModelRoutingApp } from "@/lib/types";
import { useModelRoutingTraffic } from "@/lib/use-model-routing-traffic";
import { usePersistentState } from "@/lib/use-persistent-state";
import { cn } from "@/lib/utils";
import { ModelHubAddMenu, ModelHubAddShare } from "./model-hub-add-share";
import { ModelHubConnectDrawer } from "./model-hub-connect-drawer";
import type { ModelRoutingController } from "./model-hub-controller";
import { OutletSentence } from "./model-hub-destination";
import { ModelHubHistoryDrawer } from "./model-hub-history-drawer";
import { ModelHubRequests, chip } from "./model-hub-requests";
import { ModelHubRuleBackup, ModelHubRuleEditor, ModelHubRuleSetup, RULE_SETUP_ID, emptyBox, modelRouteEditorId } from "./model-hub-rule-editor";
import { ModelHubSaveBar } from "./model-hub-save-bar";
import { type QueueAction } from "./model-hub-share-queue";
import { ModelHubTestDrawer } from "./model-hub-test-drawer";
import { GatewayNoShares } from "./gateway-no-shares";
import { ModelHubLayerLogo, ModelHubToolList, ModelHubToolOptions, modelHubLayerName, type ToolRequestStats } from "./model-hub-tool-list";

type View = "routes" | "requests";
const PROTOCOL_KEYS: Record<ModelRoutingProtocol, MessageKey> = {
  claude: "modelHub.protocol.claude", codex: "modelHub.protocol.codex", gemini: "modelHub.protocol.gemini",
};
const isProtocol = (app: unknown): app is ModelRoutingProtocol => MODEL_ROUTING_PROTOCOLS.includes(app as ModelRoutingProtocol);
const newRuleId = () => `new:${crypto.randomUUID()}`;
const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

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

export function ModelHubPanel({ controller, focus }: {
  controller: ModelRoutingController;
  focus: GatewayRuleFocus | null;
}) {
  const { locale, t } = useLocaleText();
  const { profile, routes, agentLayers } = controller;
  const [view, showView] = useGatewayView();
  const [savedProtocol, setSavedProtocol] = usePersistentState<ModelRoutingProtocol | null>("tokenswitch_router_model_hub_protocol_v1", null, { writeOnHydrate: false });
  const [savedLayer, setSavedLayer] = usePersistentState<ModelRoutingLayer>("tokenswitch_router_model_hub_layer_v1", DEFAULT_MODEL_ROUTING_LAYER, { writeOnHydrate: false });
  const [toolKeys, setToolKeys, toolsReady] = usePersistentState("tokenswitch_router_model_hub_tools_v1", DEFAULT_GATEWAY_TOOLS, { writeOnHydrate: false });
  /** Phones show either the tool list or one tool. */
  const [detail, setDetail] = React.useState(false);
  const [openRules, setOpenRules] = React.useState<Record<string, boolean>>({});
  /** A rule the save bar led to; its problem shows even while the name is empty. */
  const [flagged, setFlagged] = React.useState("");
  const [drawer, setDrawer] = React.useState<"connect" | "test" | "history" | null>(null);
  const [restored, setRestored] = React.useState(false);
  const [confirm, setConfirm] = React.useState<"reload" | null>(null);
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
  const tools = gatewayToolList(toolKeys, layers, [...(saved.agentLayers || []), ...(agentLayers || [])]
    .filter(item => item.routes.length).map(item => item.agentKey), layer);
  const agentKey = layer === DEFAULT_MODEL_ROUTING_LAYER ? null : layer;
  const protocols = visibleLayerProtocols(draft, layer);
  const wanted = isProtocol(savedProtocol) ? savedProtocol : profile ? defaultModelRoutingProtocol(routes, profile.eligibleShares) : "codex";
  const app = protocols.includes(wanted) ? wanted : protocols[0];
  // Gemini CLI uses the default Gemini rules and has no dedicated Agent layer.
  const canConnect = !!agentKey || app === "gemini";
  const linked = focus?.protocol === app && (!layered || focus.layer === layer) ? focus : null;
  const protocolLabel = (value: ModelRoutingApp) => isProtocol(value) ? t(PROTOCOL_KEYS[value]) : value;

  const showProtocol = React.useCallback(({ layer, protocol }: GatewayRuleFocus) => {
    setSavedLayer(layer);
    if (isProtocol(protocol)) setSavedProtocol(protocol);
    setDetail(true);
    showView("routes");
  }, [setSavedLayer, setSavedProtocol, showView]);
  React.useEffect(() => {
    if (!focus) return;
    showProtocol(focus);
    if (!focus.expand?.length) return;
    const expanded = Object.fromEntries(focus.expand.map(id => [id, true]));
    setOpenRules(current => ({ ...current, ...expanded }));
  }, [focus, showProtocol]);
  // Wait for the selected tool and expanded cards to render. Refreshes must not scroll again.
  const scrolled = React.useRef<GatewayRuleFocus | null>(null);
  React.useEffect(() => {
    if (!linked?.expand?.length || scrolled.current === linked || view !== "routes" || !detail
      || !linked.expand.every(id => openRules[id])) return;
    scrolled.current = linked;
    const notes = Array.from(document.querySelectorAll<HTMLElement>("#model-hub [data-rule-backup]"));
    const note = notes.find(item => item.dataset.ruleBackup === linked.add) ?? notes[0];
    note?.scrollIntoView({ block: "center" });
  }, [linked, view, detail, openRules]);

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
  const toolRequests = trafficStatus === "ready" ? requestStats : {};
  const troubled = React.useMemo(() => events.filter(requestHadFailure).length, [events]);

  const busy = controller.busy || controller.loading;
  const edits = React.useMemo(() => routingEdits(saved, draft), [saved, draft]);
  React.useEffect(() => { if (!edits.length) setRestored(false); }, [edits.length]);
  const problem = React.useMemo(() => firstRoutingProblem(draft), [draft]);
  const outlets = (target: ModelRoutingLayer) => visibleLayerProtocols(draft, target).map(item => protocolOutlet(profile, draft, target, item));
  const outlet = protocolOutlet(profile, draft, layer, app);
  const layerRoutes = layerModelRoutes(routes, agentLayers, layer);
  const full = (outlet.inherited ? routes : layerRoutes).length >= MAX_USER_MODEL_ROUTES || totalModelRouteCount(routes, agentLayers) >= MAX_TOTAL_MODEL_ROUTES;
  const suggested = suggestedRouteTargets(profile, app);
  const editLayer = layered ? { layer } : {};
  const nameOf = (id: string) => shareDisplayName(profile?.eligibleShares.find(share => share.shareId === id), t("gateway.history.missing"));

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
  const openRule = (target: RequestRuleTarget) => {
    showProtocol(target);
    const { clientId } = target;
    if (clientId) setOpenRules(current => ({ ...current, [clientId]: true }));
    const focus = (tries: number) => {
      const node = document.getElementById(clientId ? modelRouteEditorId(clientId) : RULE_SETUP_ID);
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
      backup={<ModelHubRuleBackup controller={controller} route={rule} targets={targets} layer={layer} inherited={inherited} add={linked?.add} t={t} />}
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
          <p className="text-[13px] leading-5 text-slate-600"><OutletSentence outlet={outlet} locale={locale} t={t} /></p>
        </div>
        <div className="flex min-w-0 flex-wrap gap-2 max-sm:w-full max-sm:[&>*]:grow">
          {canConnect ? <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" onPress={() => setDrawer("connect")}>
            <Plug className="size-4" aria-hidden />{agentKey ? t("gateway.connect.open") : t("gateway.connect.title", { agent: "Gemini CLI" })}</Button> : null}
          <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" onPress={() => setDrawer("test")}>
            <Play className="size-4" aria-hidden />{t("gateway.test.open")}</Button>
          {profile.revision > 0 && <Button size="sm" variant="outline" className={cn("h-9 !outline-offset-[-2px] pointer-coarse:h-11", focusRing)} onPress={() => setDrawer("history")}>
            <History className="size-4" aria-hidden />{t("gateway.history.title")}</Button>}
        </div>
      </header>

      {agentKey && detection && detection !== "route" ? <p role="note" className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs text-amber-800">
        {t(detection === "off" ? "modelHub.agent.detection.off" : "modelHub.agent.detection.observe")}</p> : null}

      {noShares && !layerRoutes.length ? <GatewayNoShares className={emptyBox} /> : nothingYet ? <div className={emptyBox}>
        <strong className="font-semibold text-slate-900">{t("gateway.start.title")}</strong>
        <p className="max-w-md">{t("gateway.start.description")}</p>
        <ul className="grid min-w-0 gap-2 text-left text-[13px] text-slate-700">
          {MODEL_ROUTING_PROTOCOLS.map(item => ({ item, ids: suggestedRouteTargets(profile, item) })).filter(({ ids }) => ids.length).map(({ item, ids }) =>
            <li key={item} className="grid min-w-0 grid-cols-[5.5rem_minmax(0,1fr)] gap-2">
              <span className="text-slate-500">{protocolLabel(item)}</span>
              <span className="min-w-0 font-mono [overflow-wrap:anywhere]">{ids.map(nameOf).join(" › ")}</span>
            </li>)}
        </ul>
        <Button id={RULE_SETUP_ID} variant="primary" size="sm" className={cn("h-9 max-w-full !outline-offset-[-2px] pointer-coarse:h-11", focusRing)}
          isDisabled={busy || !MODEL_ROUTING_PROTOCOLS.some(item => suggestedRouteTargets(profile, item).length)}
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
              {bad ? <span className={cn("model-route-dot", state.allExhausted || state.lastResort ? "bg-amber-500" : "bg-rose-500")}>
                <span className="sr-only">{t(state.lastResort ? "gateway.tools.lastResort" : state.allExhausted ? "gateway.quota.used" : "gateway.tools.noneReady")}</span>
              </span> : null}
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
          <ModelHubRuleSetup outlet={outlet} layer={layer} suggested={suggested} nameOf={nameOf} protocolLabel={protocolLabel(app)}
            disabled={busy || full} setPassthroughTargets={controller.setPassthroughTargets} t={t} />
          {exact.map(ruleCard)}
          {outlet.wildcard ? ruleCard(outlet.wildcard) : null}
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
      <div className="grid min-w-0 gap-2 md:grid-cols-[auto_minmax(0,1fr)_auto] md:gap-3">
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
        <Link className="inline-flex h-9 items-center justify-center rounded-lg border border-input bg-white px-3 text-sm text-slate-900 hover:bg-slate-50" href="/account/security/#api-token-title">{t("account.apiKeys.title")}</Link>
      </div>

      {/* With unsaved edits the save bar shows the error, next to its button. */}
      {controller.error && !edits.length ? <p role="alert" className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2.5 text-sm text-rose-700">{controller.error}</p> : null}
      {controller.refreshError ? <div role="status" className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-white py-1.5 pl-3 pr-1.5 text-xs text-slate-600">
        <span className="min-w-0 flex-1">{t("modelHub.refreshFailed")}</span>
        <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" isDisabled={busy} onPress={() => void controller.refresh()}>{t("common.reload")}</Button>
      </div> : null}

      {view === "requests" ? <ModelHubRequests key={controller.actorKey} viewerKey={controller.actorKey} history={traffic.history}
        events={events} shares={profile.eligibleShares} status={trafficStatus} captureUntil={profile.agentCapture?.until ?? null}
        protocolLabel={protocolLabel} ruleAction={event => requestRuleAction(event, profile, draft, saved)}
        onOpenRule={openRule} locale={locale} t={t} />
        : <div className={cn("grid min-w-0 rounded-xl border border-slate-200 bg-white shadow-sm", layers.length > 1 && "md:grid-cols-[17rem_minmax(0,1fr)] xl:grid-cols-[19rem_minmax(0,1fr)]")}>
          {layers.length > 1 ? <div className={cn("min-w-0 border-slate-200 md:border-r", detail && "max-md:hidden")}>
            {toolsReady ? <ModelHubToolList layers={tools.visible} value={layer} outlets={outlets} requests={toolRequests}
              onSelect={selectTool} onReorder={(from, to) => setToolKeys(moveGatewayTool(tools, from, to))} t={t}
              addTool={<ModelHubAddMenu label={t("gateway.tools.add")} title={t("gateway.tools.addTitle")}>
                <ModelHubToolOptions options={tools.options} requests={toolRequests} t={t} onToggle={key => {
                  const next = toggleGatewayTool(tools, key);
                  setToolKeys(next);
                  if (key === layer && !next.includes(key)) setSavedLayer(DEFAULT_MODEL_ROUTING_LAYER);
                }} />
              </ModelHubAddMenu>} /> : null}
          </div> : null}
          {editor}
        </div>}

      {edits.length ? <ModelHubSaveBar edits={edits} restored={restored} t={t} problem={problem} error={controller.error} conflict={controller.conflict} busy={busy}
        protocolLabel={protocolLabel} shareName={nameOf} onUndo={undo} onUndoAll={() => controller.conflict ? setConfirm("reload") : void controller.revert()}
        onSave={() => void save()} onReload={() => setConfirm("reload")}
        onFix={item => { setFlagged(item.clientId); openRule({ layer: item.layer, protocol: item.app, clientId: item.clientId }); }} /> : null}

      {canConnect ? <ModelHubConnectDrawer open={drawer === "connect"} onOpenChange={open => setDrawer(open ? "connect" : null)} agentKey={agentKey} app={app}
        modelTargets={(protocol, model) => {
          const view = protocolOutlet(profile, draft, layer, protocol);
          const rule = view.rules.find(r => r.requestedModel.trim() === model) ?? view.wildcard;
          return rule ? routeTargetViews(profile, rule).flatMap(({ share, state, shareId }) =>
            share && state !== "unavailable" ? [{ shareId, model: fixedAnswerModel(share, protocol, model) || model }] : []) : [];
        }}
        apiBaseUrl={profile.apiBaseUrl} model={modelIdeas[0] || ""} sampleModel={sampleRouteModel(outlet.targets, app)}
        allowWebSearch={outlet.targets.length > 0 && outlet.targets.every(({ share }) => share?.allowWebSearch)}
        viaSeller={outlet.rules.some(rule => routeTargetViews(profile, rule).some(({ share }) => share && share.access !== "owner"))}
        requests={agentKey && trafficStatus === "ready" ? requestStats[agentKey]?.count || 0 : null} onCopy={value => void copy(value)} /> : null}
      {drawer === "history" && <ModelHubHistoryDrawer key={`${controller.actorKey}:${profile.revision}`} layer={layer} saved={saved}
        shares={profile.eligibleShares} unsaved={controller.dirty || !!edits.length} busy={busy} conflict={controller.conflict}
        locale={locale} t={t} protocolLabel={protocolLabel} onClose={() => setDrawer(null)}
        onRestore={({ draft, droppedShares }) => {
          if (!controller.restoreDraft(profile, draft)) return;
          setRestored(true);
          setDrawer(null);
          showView("routes");
          toast.success(t("gateway.history.restored") + (droppedShares ? ` ${t(droppedShares === 1 ? "gateway.history.skippedOne" : "gateway.history.skipped", { count: droppedShares })}` : ""));
        }} />}
      <ModelHubTestDrawer open={drawer === "test"} onOpenChange={open => setDrawer(open ? "test" : null)} actorKey={controller.actorKey}
        app={app} protocol={protocolLabel(app)} layer={layer} profile={profile} blocked={controller.conflict} disabled={busy} unsaved={!!edits.length}
        model={testModel} suggestions={modelIdeas} onModel={value => setTestModels(current => ({ ...current, [testKey]: value }))}
        onComplete={controller.refresh} onCopy={value => void copy(value)} />

      <ConfirmAlertDialog open={confirm === "reload"} title={t("modelHub.unsavedTitle")} description={t("modelHub.reloadDiscardDescription")}
        confirmLabel={t("common.reload")} cancelLabel={t("common.cancel")} tone="warning" busy={busy}
        onConfirm={() => void controller.discardChanges().then(loaded => loaded && setConfirm(null))}
        onOpenChange={open => setConfirm(open ? "reload" : null)} />
    </section>
  );
}
