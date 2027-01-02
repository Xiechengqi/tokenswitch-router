"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getUserModelRouting, replaceUserModelRouting } from "@/lib/api";
import type { MessageKey } from "@/lib/i18n";
import {
  AGENT_DISPLAY_NAMES, DEFAULT_MODEL_ROUTING_LAYER, MAX_MODEL_ROUTE_CANDIDATES, MAX_MODEL_ROUTE_TARGETS,
  isAgentKey, modelRoutingErrorMessageKey, preferredModelRoutingApp,
  type DraftAgentLayer, type DraftModelRoute, type ModelRouteCommand, type ModelRouteCommandResult, type ModelRoutingLayer,
} from "@/lib/model-routing";
import { ModelRoutingSession, routingDraftIsDirty } from "@/lib/model-routing-session";
import type { ModelRoutingApp, UserModelRoutingResponse } from "@/lib/types";
import { useLoginContextKey } from "@/lib/use-login-context";
import { modelRouteEditorId } from "./model-hub-rule-editor";

export type ModelRoutingController = {
  actorKey: string;
  profile: UserModelRoutingResponse | null;
  /** Default-layer drafts. */
  routes: DraftModelRoute[];
  /** Agent-layer drafts; null when the Router has no Agent layers. */
  agentLayers: DraftAgentLayer[] | null;
  loading: boolean;
  busy: boolean;
  error: string;
  refreshError: string;
  conflict: boolean;
  dirty: boolean;
  load: () => Promise<void>;
  discardChanges: () => Promise<boolean>;
  /** Restores the saved routing in every layer. */
  revert: () => Promise<boolean>;
  restoreDraft: ModelRoutingSession["restoreDraft"];
  refresh: () => Promise<void>;
  /** Resolves to whether the Router accepted the draft. */
  save: () => Promise<boolean>;
  addRouteForShare: (shareId: string) => ModelRoutingApp | undefined;
  /** Every editing call targets the default layer unless `layer` says otherwise. */
  addExactRoute: (appType: ModelRoutingApp, shareId?: string, layer?: ModelRoutingLayer) => void;
  /** Returns whether the draft accepted the new queue. */
  setPassthroughTargets: (appType: ModelRoutingApp, shareIds: string[], options?: ModelRoutingCommandOptions) => boolean;
  removeRoute: (clientId: string, layer?: ModelRoutingLayer) => void;
  /** Swaps all rules of one protocol; an empty list makes a tool follow the default rules. */
  replaceProtocol: (appType: ModelRoutingApp, routes: DraftModelRoute[], layer?: ModelRoutingLayer) => boolean;
  /** `focus: false` leaves focus with the caller, e.g. the Share queue that
   * already keeps it on the moved row or its own buttons. */
  command: (command: ModelRouteCommand, options?: ModelRoutingCommandOptions) => ModelRouteCommandResult | undefined;
};
export type ModelRoutingCommandOptions = { focus?: boolean; layer?: ModelRoutingLayer };

export function useModelRoutingController(active: boolean, viewerKey: string): ModelRoutingController {
  const { t } = useLocaleText();
  const loginContext = useLoginContextKey();
  const session = React.useMemo(() => new ModelRoutingSession({
    getRouting: getUserModelRouting,
    replaceRouting: replaceUserModelRouting,
  }), [viewerKey, loginContext]);
  const state = React.useSyncExternalStore(session.subscribe, session.getSnapshot, session.getSnapshot);

  React.useEffect(() => {
    session.start();
    return () => session.stop();
  }, [session]);

  React.useEffect(() => {
    if (!active) { session.suspend(); return; }
    const resume = () => {
      if (document.visibilityState === "visible") void session.resume();
      else session.suspend();
    };
    resume();
    const refresh = () => {
      if (document.visibilityState === "visible") void session.refresh();
    };
    const timer = window.setInterval(refresh, 15_000);
    document.addEventListener("visibilitychange", resume);
    window.addEventListener("focus", resume);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", resume);
      window.removeEventListener("focus", resume);
      session.suspend();
    };
  }, [active, session]);

  const dirty = routingDraftIsDirty(state);
  React.useEffect(() => {
    if (!dirty) return;
    const beforeUnload = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = ""; };
    window.addEventListener("beforeunload", beforeUnload);
    return () => window.removeEventListener("beforeunload", beforeUnload);
  }, [dirty]);

  const runCommand = React.useCallback((command: ModelRouteCommand, options?: ModelRoutingCommandOptions) => {
    const result = session.command(command, options?.layer);
    if (result?.changed && result.focus && command.kind !== "set_model" && options?.focus !== false) {
      const focus = result.focus;
      const applyFocus = (retry = true) => {
        const section = document.getElementById(modelRouteEditorId(focus.clientId));
        const append = command.kind === "append_targets";
        const selector = append ? "[data-model-route-row]" : "[data-model-route-target]";
        const target = section && focus.shareId && Array.from(section.querySelectorAll<HTMLElement>(selector))
          .find(node => node.dataset.modelRouteTarget === focus.shareId || node.dataset.modelRouteRow === focus.shareId);
        if (retry && (append ? !target : !section && focus.control !== "add")) {
          requestAnimationFrame(() => applyFocus(false));
          return;
        }
        const node = focus.control === "add" ? document.querySelector<HTMLElement>("[data-add-model-route]")
          : focus.control === "model" ? section?.querySelector<HTMLElement>("input") || section
          : target || section;
        if (append) node?.scrollIntoView({ block: "center" });
        node?.focus();
      };
      requestAnimationFrame(() => applyFocus());
    }
    return result;
  }, [session]);
  const addExactRoute = React.useCallback((appType: ModelRoutingApp, shareId?: string, layer?: ModelRoutingLayer) => {
    runCommand({ kind: "add_exact", clientId: `new:${crypto.randomUUID()}`, appType, shareId }, layer ? { layer } : undefined);
  }, [session, runCommand]);
  const addRouteForShare = React.useCallback((shareId: string) => {
    const share = session.getSnapshot().profile?.eligibleShares.find(item => item.shareId === shareId);
    if (!share) return;
    const app = preferredModelRoutingApp(share);
    addExactRoute(app, shareId);
    return app;
  }, [addExactRoute, session]);
  const setPassthroughTargets = React.useCallback((app: ModelRoutingApp, ids: string[], options?: ModelRoutingCommandOptions) =>
    !!runCommand({ kind: "set_default_targets", appType: app, clientId: `new:${crypto.randomUUID()}`, shareIds: ids }, options)?.changed,
  [runCommand]);
  const removeRoute = React.useCallback((clientId: string, layer?: ModelRoutingLayer) => {
    runCommand({ kind: "remove_rule", clientId }, layer ? { layer } : undefined);
  }, [runCommand]);

  const replaceProtocol = React.useCallback((appType: ModelRoutingApp, routes: DraftModelRoute[], layer?: ModelRoutingLayer) =>
    !!runCommand({ kind: "replace_protocol", appType, routes }, layer ? { layer, focus: false } : { focus: false })?.changed,
  [runCommand]);

  const validationKeys: Record<NonNullable<typeof state.validation>, MessageKey> = {
    required: "modelHub.validationRequired", duplicate: "modelHub.validationDuplicate",
    too_many: "modelHub.validationTooMany", pattern: "modelHub.validationPattern",
    too_many_candidates: "modelHub.validationTooManyCandidates",
    duplicate_candidate: "modelHub.validationDuplicateCandidate",
    target_unavailable: "modelHub.targetUnavailable",
    too_many_total: "modelHub.agent.validation.tooManyTotal",
  };
  // Agent-layer errors are translated; every other Router error keeps its text.
  const errorKey = state.errorInfo ? modelRoutingErrorMessageKey(state.errorInfo.code, state.errorInfo.details) : null;
  const errorAgent = state.errorInfo?.details?.agentKey;
  const translatedError = errorKey ? t(errorKey, {
    agent: isAgentKey(errorAgent) ? AGENT_DISPLAY_NAMES[errorAgent] : typeof errorAgent === "string" ? errorAgent : "",
    limit: typeof state.errorInfo?.details?.limit === "number" ? state.errorInfo.details.limit : 100,
  }) : "";
  const validationLayer = state.agentLayers && state.validationLayer && state.validationLayer !== DEFAULT_MODEL_ROUTING_LAYER
    ? state.validationLayer : null;
  const limits = { max: MAX_MODEL_ROUTE_TARGETS, backups: MAX_MODEL_ROUTE_CANDIDATES };
  const validationMessage = state.validation ? t(validationKeys[state.validation], limits) : "";
  return {
    ...state,
    actorKey: JSON.stringify([viewerKey, loginContext]),
    error: translatedError || state.error || (validationMessage && validationLayer
      ? t("modelHub.agent.validation.inLayer", { layer: AGENT_DISPLAY_NAMES[validationLayer], message: validationMessage }) : validationMessage)
      || (state.commandError ? t(`modelHub.command.${state.commandError}` as MessageKey, limits) : ""),
    dirty: routingDraftIsDirty(state),
    load: async () => { await session.load(); },
    discardChanges: () => session.load(true),
    revert: session.revert,
    restoreDraft: session.restoreDraft,
    refresh: session.refresh,
    save: session.save,
    addExactRoute, addRouteForShare, setPassthroughTargets, removeRoute, replaceProtocol,
    command: runCommand,
  };
}
