// What the gateway page shows about a routing draft: where each tool's requests
// go now, which targets are held back, and how pending edits read as sentences.
// Pure helpers only; nothing here changes a draft or calls the Router.
import { normalizeCompactTierLabel, countdownStr } from "@/components/dashboard/share-dashboard-utils";
import { dailyQuotaState, usageText } from "@/components/market/daily/model";
import { usdLimitToMicros, valueQuotaAvailability } from "@/lib/share-value-quota";
import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import {
  DEFAULT_MODEL_ROUTING_LAYER, MAX_MODEL_ROUTE_TARGETS, MAX_TOTAL_MODEL_ROUTES, MODEL_ROUTING_PROTOCOLS, WILDCARD_MODEL, diffModelRoutingLayers, draftAgentLayers, effectiveModelRoutes,
  agentLayerFor, isAgentKey, isWildcardModel, layerModelRoutes, layerProtocols, modelRouteDeepLinkShareId, modelRouteStrategy, modelRouteTargets,
  modelRoutingShareAccountView, moveModelRouteTarget, routeStrategyFields, sharesForProtocol, totalModelRouteCount,
  type DraftAgentLayer, type DraftModelRoute, type GatewayRuleFocus, type ModelRoutingLayer, type ModelRoutingLayerChange, type ModelRoutingProtocol,
} from "@/lib/model-routing";
import { routingDrafts } from "@/lib/model-routing-session";
import { answerFailed, is2xx, shareAttemptFailed, trafficAgentInfo, trafficAgentRouted, trafficEnded } from "@/lib/model-routing-traffic";
import type {
  AgentKey, ModelRouteAttempt, ModelRouteCooldown, ModelRouteExpiry, ModelRouteTrafficEvent, ModelRoutingApp, UserModelRoutingResponse, UserModelRoutingShare,
  ModelRoutingHistoryPage, ModelRoutingVersion, UserModelRouteInput, UserModelRoutingShareCapability,
} from "@/lib/types";

export type RoutingDraft = { routes: DraftModelRoute[]; agentLayers: DraftAgentLayer[] | null };
type RoutingProfile = Pick<UserModelRoutingResponse, "eligibleShares" | "routes" | "agentLayers" | "routeCooldowns">;

export { shareDisplayName } from "@/lib/share-display-name";

export const DEFAULT_GATEWAY_TOOLS: AgentKey[] = ["claude-code", "codex", "grok", "agy"];

/** The default layer stays outside both lists. An empty selection is intentional. */
export function gatewayToolList(
  saved: unknown, supported: readonly ModelRoutingLayer[], own: readonly AgentKey[], current: ModelRoutingLayer = DEFAULT_MODEL_ROUTING_LAYER,
) {
  const keys = supported.filter(isAgentKey);
  const selected = Array.isArray(saved) && saved.every(key => typeof key === "string") ? saved : DEFAULT_GATEWAY_TOOLS;
  const order = [...new Set(selected.filter(isAgentKey).filter(key => keys.includes(key)))];
  for (const key of keys) if (own.includes(key) && !order.includes(key)) order.push(key);
  const options = keys.map(key => ({ key, checked: order.includes(key), locked: own.includes(key) }));
  // Keep an open tool visible without adding it to the user's selection.
  const visible = isAgentKey(current) && keys.includes(current) && !order.includes(current) ? [...order, current] : order;
  return { order, visible, options };
}

export function moveGatewayTool({ order, visible }: ReturnType<typeof gatewayToolList>, from: number, to: number) {
  const next = moveModelRouteTarget(visible, from, to);
  if (next === visible) return order;
  return next.filter(key => key === visible[from] || order.includes(key));
}

export function toggleGatewayTool({ order, options }: ReturnType<typeof gatewayToolList>, key: AgentKey) {
  const item = options.find(option => option.key === key);
  if (!item || item.locked) return order;
  return item.checked ? order.filter(id => id !== key) : [...order, key];
}

export function shareCapability(share: UserModelRoutingShare | undefined, app: ModelRoutingApp): UserModelRoutingShareCapability | undefined {
  return share?.apps.includes(app) ? share.appCapabilities?.find(item => item.app === app) : undefined;
}

/** Display and search the same account text the viewer can see for this protocol. */
export function routingShareDetails(
  share: UserModelRoutingShare | undefined, app: ModelRoutingApp, locale: AppLocale, t: (key: MessageKey) => string,
) {
  const capability = shareCapability(share, app);
  const provider = capability?.providerName?.trim() || share?.providerIdentity?.displayName?.trim() || "";
  const plan = capability?.quota?.plan?.trim() || capability?.subscriptionLevel?.trim() || "";
  const unavailable = t("dashboard.providerUnavailable");
  const view = share && modelRoutingShareAccountView(share, app, locale, {
    passthrough: t("dashboard.modelPolicyPassthrough"), unavailable, t,
  });
  const identity = view?.identityLine?.trim() || "";
  const account = ["-", unavailable, provider, plan].includes(identity) ? "" : identity;
  return { capability, view, account, provider, plan };
}

// ---- Targets and the current outlet ----

/** `unavailable`: revoked, deleted or no longer serving this protocol. */
export type RouteTargetState = "ready" | "cooling" | "exhausted" | "offline" | "unavailable";
export type RouteTargetView = {
  shareId: string; share?: UserModelRoutingShare; state: RouteTargetState; cooldown?: ModelRouteCooldown; expiry?: ModelRouteExpiry;
};

/** These preferences change order but always allow a last resort. */
export function isAnswerDeferred(item?: ModelRouteCooldown): item is ModelRouteCooldown & { reason: "unfinished" | "no_response" } {
  return item?.reason === "unfinished" || item?.reason === "no_response";
}

/** The wait is over and nothing is testing the target, so the next request goes there. */
export function isRetryDue(item?: ModelRouteCooldown) {
  return !!item && !isAnswerDeferred(item) && item.remainingSecs <= 0 && !item.probing;
}

/** What holds `shareId` back for this rule. An account-level cooldown
 * covers every rule of the protocol, so an unsaved rule sees it too. */
export function targetCooldown(profile: RoutingProfile | null, app: ModelRoutingApp, routeId: string, shareId: string) {
  const held = profile?.routeCooldowns?.filter(item => item.targetShareId === shareId
    && (!isAnswerDeferred(item) || item.remainingSecs > 0)) || [];
  const own = held.find(item => item.routeId === routeId);
  if (own || !held.length) return own;
  const saved = [...profile!.routes, ...(profile!.agentLayers || []).flatMap(layer => layer.routes)];
  return held.find(item => item.scope === "account" && saved.some(route => route.id === item.routeId && route.appType === app));
}

function routeTargetView(profile: RoutingProfile | null, route: DraftModelRoute, shareId: string, share?: UserModelRoutingShare): RouteTargetView {
  if (!share) return { shareId, state: "unavailable" };
  if (!share.isOnline) return { shareId, share, state: "offline" };
  const cooldown = targetCooldown(profile, route.appType, route.clientId, shareId);
  if ((!cooldown || isAnswerDeferred(cooldown)) && share.myQuota?.exhausted) return { shareId, share, state: "exhausted" };
  return cooldown ? { shareId, share, state: "cooling", cooldown } : { shareId, share, state: "ready" };
}

export function routeTargetViews(profile: RoutingProfile | null, route: DraftModelRoute): RouteTargetView[] {
  const targets = modelRouteTargets(route).map(shareId => routeTargetView(profile, route, shareId,
    profile?.eligibleShares.find(item => item.shareId === shareId && item.apps.includes(route.appType))));
  if (modelRouteStrategy(route) === "expiring") {
    // Ordinals come from the Router. No dates or amounts are needed to sort.
    const model = route.requestedModel.trim();
    for (const target of targets) {
      const values = shareCapability(target.share, route.appType)?.expiries;
      target.expiry = values && (Object.hasOwn(values, model) ? values[model] : values["*"]);
    }
    const group = (target: RouteTargetView) => target.state === "exhausted" ? 3
      : isAnswerDeferred(target.cooldown) ? (target.cooldown.reason === "unfinished" ? 1 : 2) : 0;
    const defer = targets.some(target => !group(target));
    const usable = (target: RouteTargetView) => target.state === "ready" || !!group(target) || isRetryDue(target.cooldown);
    targets.sort((a, b) => Number(!!a.share?.maintenance) - Number(!!b.share?.maintenance)
      || (defer ? group(a) - group(b) : 0)
      || Number(usable(b)) - Number(usable(a))
      || (usable(a) ? (a.expiry?.rank ?? 0) - (b.expiry?.rank ?? 0) : 0));
  }
  // Offline or cooling alternatives (and unsaved removals) can leave only
  // deferred targets. They still answer in the original order.
  if (targets.some(target => target.state === "ready")) return targets;
  return targets.map(target => isAnswerDeferred(target.cooldown)
    ? { ...target, cooldown: undefined, state: "ready" } : target);
}

export type ProtocolOutlet = {
  app: ModelRoutingProtocol;
  /** This layer has no rule for the protocol and shows the default layer's. */
  inherited: boolean;
  rules: DraftModelRoute[];
  /** The rule every unlisted model uses. */
  wildcard: DraftModelRoute | null;
  targets: RouteTargetView[];
  balanced: boolean;
  /** Where a new session starts; the balanced strategy has no single answer. */
  current: RouteTargetView | null;
  /** The cooling Share to try when none are ready: a finished wait goes first. */
  lastResort: RouteTargetView | null;
  ready: number;
  allExhausted: boolean;
};

export function protocolOutlet(
  profile: RoutingProfile | null, draft: RoutingDraft, layer: ModelRoutingLayer, app: ModelRoutingProtocol,
): ProtocolOutlet {
  const own = layer === DEFAULT_MODEL_ROUTING_LAYER ? null : agentLayerFor(draft.agentLayers, layer);
  const entries = effectiveModelRoutes(draft.routes, own, app);
  const rules = entries.map(entry => entry.route);
  // A second `*` typed into an exact rule is an error to repair, not the fallback.
  const wildcard = rules.find(route => isWildcardModel(route.requestedModel)) || null;
  const targets = wildcard ? routeTargetViews(profile, wildcard) : [];
  const ready = targets.filter(target => target.state === "ready");
  const cooling = ready.length ? [] : targets.filter(({ state, share }) => state === "cooling" && !share?.myQuota?.exhausted);
  return {
    app, rules, wildcard, targets, ready: ready.length,
    inherited: layer !== DEFAULT_MODEL_ROUTING_LAYER && !own?.routes.some(route => route.appType === app),
    balanced: modelRouteStrategy(wildcard) === "balanced",
    current: ready[0] || null,
    lastResort: cooling.find(({ cooldown }) => isRetryDue(cooldown)) ?? cooling.find(({ cooldown }) =>
      (cooldown?.scope === "route" && cooldown.reason === "failure") ||
      (cooldown?.scope === "account" && cooldown.reason === "unauthorized")) ?? null,
    allExhausted: targets.length > 0 && targets.every(target => target.state === "exhausted"),
  };
}

/** Protocols a layer shows: the ones its tool speaks, then any other protocol
 * that already holds rules, so those stay reachable. */
export function visibleLayerProtocols(draft: RoutingDraft, layer: ModelRoutingLayer): ModelRoutingProtocol[] {
  const own = layerProtocols(layer);
  if (layer === DEFAULT_MODEL_ROUTING_LAYER) return [...own];
  const routes = layerModelRoutes(draft.routes, draft.agentLayers, layer);
  return [...own, ...MODEL_ROUTING_PROTOCOLS.filter(app => !own.includes(app) && routes.some(route => route.appType === app))];
}

/** Only the signed-in gateway workspace consumes these page coordinates. */
export function gatewayDeepLink(search: string, draft: RoutingDraft | null, profile?: RoutingProfile) {
  if (!draft) return null;
  const params = new URLSearchParams(search);
  // A recommendation link must never invoke the Share card's add-route action.
  const hasAdd = params.has("add");
  const shareId = hasAdd ? null : modelRouteDeepLinkShareId(search);
  if (!shareId && !hasAdd && !params.has("protocol") && !params.has("tool")) return null;
  const protocol = MODEL_ROUTING_PROTOCOLS.find(app => app === params.get("protocol"));
  const tool = params.get("tool");
  const focus: GatewayRuleFocus | null = protocol && (hasAdd || params.get("action") !== "add-route")
    ? { protocol, layer: isAgentKey(tool) && visibleLayerProtocols(draft, tool).includes(protocol) ? tool : DEFAULT_MODEL_ROUTING_LAYER } : null;
  if (focus && hasAdd) {
    const names = params.getAll("add");
    // Match upstream::safe_name exactly. Only a ready candidate can use this preference.
    if (names.length === 1 && /^[a-zA-Z0-9-]{1,63}$/.test(names[0])) focus.add = names[0];
    if (profile) focus.expand = protocolOutlet(profile, draft, focus.layer, focus.protocol).rules
      .filter(rule => needsBackup(routeTargetViews(profile, rule))).map(rule => rule.clientId);
  }
  return { shareId, focus };
}

// ---- Quota ----

export type QuotaMeter = { label: string; remaining: number; resetsIn: string };
const MAX_METERS = 3;

export function myQuotaMeter(quota: UserModelRoutingShare["myQuota"]) {
  if (!quota) return;
  const state = dailyQuotaState(quota.usedPicos, quota.limitUsd);
  const available = valueQuotaAvailability(quota.usedPicos, usdLimitToMicros(String(quota.limitUsd)));
  // A refusal can precede the latest usage report.
  const empty = quota.exhausted || state === "exhausted";
  return {
    remaining: empty ? 0 : 100 - (available?.basisPoints ?? 0) / 100,
    amount: usageText(empty ? "0" : available?.remainingPicos ?? null),
    limit: `$${quota.limitUsd.toLocaleString("en-US")}`,
    low: empty || state === "low",
  };
}

function quotaWindows(quota: UserModelRoutingShareCapability["quota"]) {
  return (quota?.tiers || []).filter(tier => typeof tier.utilization === "number" && Number.isFinite(tier.utilization)
    && !tier.buddyCreditBoundary && !/^credits?$/i.test(tier.unit?.trim() || ""));
}

/** Remaining percentage per quota window. Credit packages are counted in units,
 * not windows, and keep their text line instead. */
export function quotaMeters(quota: UserModelRoutingShareCapability["quota"], locale: AppLocale, now = Date.now()): QuotaMeter[] {
  return quotaWindows(quota).slice(0, MAX_METERS).map(tier => ({
    label: normalizeCompactTierLabel(tier.label || tier.name, locale),
    remaining: Math.round(Math.min(100, Math.max(0, 100 - tier.utilization!))),
    resetsIn: countdownStr(tier.resetsAt, now),
  }));
}

/** The upstream model a fixed-model Share always answers with, when it is not
 * the model this rule asks for. Null for pass-through Shares. */
export function fixedAnswerModel(share: UserModelRoutingShare | undefined, app: ModelRoutingApp, requestedModel: string) {
  const policy = shareCapability(share, app)?.modelPolicy;
  const model = policy?.mode === "single" ? policy.upstreamModel.trim() : "";
  return model && model !== requestedModel.trim() ? model : null;
}

/** A model the rule can answer now, for tools whose setup must name one. */
export function sampleRouteModel(targets: RouteTargetView[], app: ModelRoutingApp) {
  for (const { share, state } of targets) {
    if (!share || state === "unavailable") continue;
    const health = shareCapability(share, app)?.modelHealthStatus;
    const model = fixedAnswerModel(share, app, "") || (health?.state === "healthy" && health.model);
    if (model) return model;
  }
  return null;
}

/** Map insertion order breaks ties in favour of the first Share in the draft. */
export function mixedAnswerModels(targets: RouteTargetView[], app: ModelRoutingApp, requestedModel: string) {
  const counts = new Map<string | null, number>();
  for (const { share, state } of targets) {
    if (!share || state === "unavailable") continue;
    const model = fixedAnswerModel(share, app, requestedModel);
    counts.set(model, (counts.get(model) ?? 0) + 1);
  }
  if (counts.size < 2) return null;
  return { models: [...counts].sort((a, b) => b[1] - a[1]).slice(0, 3), total: counts.size };
}

// ---- Starting points ----

function quotaLeft(share: UserModelRoutingShare, capability?: UserModelRoutingShareCapability) {
  const remaining = quotaWindows(capability?.quota).map(tier => Math.max(0, 100 - tier.utilization!));
  const daily = myQuotaMeter(share.myQuota);
  if (daily) remaining.push(daily.remaining);
  // Keep the same estimate for unknown quotas as the new-rule suggestions.
  return remaining.length ? Math.min(100, ...remaining) : 10;
}

function needsBackup(targets: RouteTargetView[]) {
  return targets.length > 0 && !targets.some(target => target.state === "ready" || isAnswerDeferred(target.cooldown));
}

/** A link can prefer a subdomain only among the viewer's usable alternatives. */
export function suggestedRuleBackup(profile: RoutingProfile, rule: DraftModelRoute, add?: string, targets = routeTargetViews(profile, rule)) {
  if (!needsBackup(targets) || targets.length >= MAX_MODEL_ROUTE_TARGETS) return;
  const family = (share?: UserModelRoutingShare) => share?.providerIdentity?.category === "custom" ? undefined : share?.providerIdentity?.familyId;
  const answer = (share?: UserModelRoutingShare) => fixedAnswerModel(share, rule.appType, rule.requestedModel);
  const used = new Set(targets.map(target => target.shareId));
  const original = targets.map(({ share }) => ({ family: family(share), model: answer(share) }));
  const choices = sharesForProtocol(profile.eligibleShares, rule.appType).flatMap(share => {
    const provider = family(share);
    if (!provider || used.has(share.shareId) || share.maintenance || (share.access !== "owner" && share.access !== "shared")) return [];
    if (!original.some(item => item.family === provider) || routeTargetView(profile, rule, share.shareId, share).state !== "ready") return [];
    const model = answer(share);
    const same = original.some(item => item.family === provider && item.model === model);
    return [{ share, preferred: share.subdomain === add, same, left: quotaLeft(share, shareCapability(share, rule.appType)) }];
  });
  return choices.sort((a, b) => Number(b.preferred) - Number(a.preferred) || Number(b.same) - Number(a.same) || b.left - a.left
    || a.share.subdomain.localeCompare(b.share.subdomain, "en") || a.share.shareId.localeCompare(b.share.shareId, "en"))[0]?.share;
}

/** Up to `limit` Shares for a new rule: online ones that pass the model name
 * through come first, then the ones with the most quota left. */
export function suggestedRouteTargets(profile: RoutingProfile | null, app: ModelRoutingApp, limit = 3): string[] {
  const shares = sharesForProtocol(profile?.eligibleShares || [], app).filter(share => share.isOnline);
  const score = (share: UserModelRoutingShare) => {
    const capability = shareCapability(share, app);
    return {
      held: targetCooldown(profile, app, "", share.shareId) ? 1 : 0,
      fixed: capability?.modelPolicy?.mode === "single" ? 1 : 0,
      left: quotaLeft(share, capability),
    };
  };
  return shares.map(share => ({ id: share.shareId, ...score(share) }))
    .sort((a, b) => Number(!a.left) - Number(!b.left) || a.held - b.held || a.fixed - b.fixed || b.left - a.left)
    .slice(0, limit).map(item => item.id);
}

function ruleWithTargets(rule: DraftModelRoute, clientId: string, targets: string[]): DraftModelRoute {
  const [targetShareId, ...candidates] = targets;
  return {
    clientId, appType: rule.appType, requestedModel: rule.requestedModel, targetShareId, candidates,
    ...(candidates.length || rule.strategy === "expiring" ? routeStrategyFields(rule) : {}),
  };
}

/** Default-layer rules as a tool's own starting point. Targets the viewer can
 * no longer use are left out: a new rule may not introduce them. */
export function copyRulesForLayer(rules: DraftModelRoute[], eligibleShares: UserModelRoutingShare[], newId: () => string): DraftModelRoute[] {
  return rules.flatMap(rule => {
    const eligible = new Set(sharesForProtocol(eligibleShares, rule.appType).map(share => share.shareId));
    const targets = modelRouteTargets(rule).filter(id => eligible.has(id));
    return targets.length ? [ruleWithTargets(rule, newId(), targets)] : [];
  });
}

/** Model names clients really asked for on this protocol, most used first, then
 * names other rules already use. Upstream names of Shares are never offered:
 * they are what an account answers with, not what a client sends. */
export function requestedModelSuggestions(
  events: ModelRouteTrafficEvent[], draft: RoutingDraft, app: ModelRoutingApp, taken: string[], limit = 6,
): string[] {
  const seen = new Map<string, number>();
  for (const event of events) if (event.appType === app) seen.set(event.requestedModel, (seen.get(event.requestedModel) || 0) + 1);
  for (const route of [...draft.routes, ...(draft.agentLayers || []).flatMap(layer => layer.routes)]) {
    const model = route.requestedModel.trim();
    if (route.appType === app && !seen.has(model)) seen.set(model, 0);
  }
  const used = new Set(taken.map(model => model.trim()));
  return [...seen].filter(([model]) => model && !model.includes(WILDCARD_MODEL) && !used.has(model))
    .sort((a, b) => b[1] - a[1]).slice(0, limit).map(([model]) => model);
}

// ---- Saved versions ----

export type HistoryScope = ModelRoutingLayer | "all";
const ruleKey = (rule: UserModelRouteInput) => `${rule.appType}:${rule.requestedModel}`;

/** Snapshots lack database IDs. Stable keys let consecutive saves use the
 * same diff and strategy conversion as the editor, including legacy arrays. */
export function routingHistoryDraft(version: Pick<ModelRoutingVersion, "routes" | "agentLayers">): RoutingDraft {
  const withIds = (layer: ModelRoutingLayer, rules: UserModelRouteInput[]) =>
    rules.map(rule => ({ ...rule, id: `new:history:${layer}:${ruleKey(rule)}` }));
  return {
    routes: routingDrafts({ routes: withIds(DEFAULT_MODEL_ROUTING_LAYER, version.routes) }),
    agentLayers: draftAgentLayers({ agentLayers: version.agentLayers.map(({ agentKey, routes }) =>
      ({ agentKey, routes: withIds(agentKey, routes) })) }),
  };
}

/** Compare adjacent saves before filtering. The last row of a partial page
 * needs its predecessor from the next page before we know what changed. */
export function routingHistoryRows({ versions, next }: ModelRoutingHistoryPage, scope: HistoryScope) {
  const drafts = versions.map(routingHistoryDraft);
  const rows = [];
  for (const [i, { revision, createdAt }] of versions.entries()) {
    const previous = drafts.at(i + 1) ?? (revision === 1 ? { routes: [], agentLayers: [] } : null);
    if (!previous && next !== null) continue;
    const edits = previous ? routingEdits(previous, drafts[i]).filter(edit => scope === "all" || edit.layer === scope) : [];
    if (previous && !edits.length) continue;
    const current: boolean = rows.length === 0;
    rows.push({ revision, createdAt, current, edits, target: current ? previous : drafts[i] });
  }
  return rows;
}

export function restoreRoutingVersion(
  saved: RoutingDraft, shares: UserModelRoutingShare[], version: RoutingDraft, scope: HistoryScope,
) {
  const dropped = new Set<string>();
  let skippedRules = 0, restoredRules = 0;
  const eligible = new Map(MODEL_ROUTING_PROTOCOLS.map(app =>
    [app, new Set(sharesForProtocol(shares, app).map(share => share.shareId))]));
  const restore = (layer: ModelRoutingLayer, current: DraftModelRoute[]) => {
    if (scope !== "all" && scope !== layer) return current;
    const existing = new Map(current.map(rule => [ruleKey(rule), rule]));
    return layerModelRoutes(version.routes, version.agentLayers, layer).flatMap(rule => {
      const previous = existing.get(ruleKey(rule));
      const targets: string[] = [];
      for (const id of modelRouteTargets(rule)) {
        // PUT allows an unavailable primary to stay or move down, but never
        // promotes an unavailable backup, even when earlier Shares vanished.
        if (eligible.get(rule.appType)?.has(id) || previous?.targetShareId === id
          || (targets.length && previous?.candidates?.includes(id))) targets.push(id);
        else dropped.add(id);
      }
      if (!targets.length) {
        skippedRules++;
        return previous ? [previous] : [];
      }
      restoredRules++;
      return [ruleWithTargets(rule, previous?.clientId ?? rule.clientId, targets)];
    });
  };
  const routes = restore(DEFAULT_MODEL_ROUTING_LAYER, saved.routes);
  const agentLayers = saved.agentLayers?.map(layer => ({ ...layer, routes: restore(layer.agentKey, layer.routes) })) ?? null;
  const allUnavailable = skippedRules > 0 && !restoredRules;
  const draft = allUnavailable ? saved : { routes, agentLayers };
  return {
    draft, droppedShares: dropped.size, skippedRules, allUnavailable,
    changed: diffModelRoutingLayers(saved, draft).length > 0,
    tooMany: totalModelRouteCount(draft.routes, draft.agentLayers) > MAX_TOTAL_MODEL_ROUTES,
  };
}

// ---- Pending edits ----

export type RoutingEdit = {
  key: string; layer: ModelRoutingLayer; app: ModelRoutingApp;
  /** `own` / `inherit`: the tool stopped or started following the default rules. */
  kind: "own" | "inherit" | "rule";
  change?: ModelRoutingLayerChange["change"];
};

/** Pending edits as the user made them: switching a tool between the default
 * rules and its own counts once, however many rules it copied or dropped. */
export function routingEdits(saved: RoutingDraft, draft: RoutingDraft): RoutingEdit[] {
  const edits: RoutingEdit[] = [];
  const switched = new Set<string>();
  const holds = (source: RoutingDraft, layer: ModelRoutingLayer, app: ModelRoutingApp) =>
    layerModelRoutes(source.routes, source.agentLayers, layer).some(route => route.appType === app);
  for (const { layer, key, change } of diffModelRoutingLayers(saved, draft)) {
    const app = (change.after || change.before)!.appType;
    if (layer !== DEFAULT_MODEL_ROUTING_LAYER) {
      const before = holds(saved, layer, app), after = holds(draft, layer, app);
      if (before !== after) {
        const group = `${layer}:${app}`;
        if (!switched.has(group)) edits.push({ key: group, layer, app, kind: after ? "own" : "inherit" });
        switched.add(group);
        continue;
      }
    }
    edits.push({ key, layer, app, kind: "rule", change });
  }
  return edits;
}

export type RoutingProblem = {
  layer: ModelRoutingLayer; app: ModelRoutingApp; clientId: string; kind: "model" | "pattern" | "duplicate" | "target";
};

export function ruleProblem(route: DraftModelRoute, layerRoutes: DraftModelRoute[]): RoutingProblem["kind"] | null {
  const model = route.requestedModel.trim();
  if (!model) return "model";
  if (model !== WILDCARD_MODEL && model.includes(WILDCARD_MODEL)) return "pattern";
  if (layerRoutes.some(other => other !== route && other.appType === route.appType && other.requestedModel.trim() === model)) return "duplicate";
  return route.targetShareId ? null : "target";
}

/** The first rule that would stop a save, so the save bar can lead to it. */
export function firstRoutingProblem(draft: RoutingDraft): RoutingProblem | null {
  const layers: Array<[ModelRoutingLayer, DraftModelRoute[]]> = [
    [DEFAULT_MODEL_ROUTING_LAYER, draft.routes],
    ...(draft.agentLayers || []).map(layer => [layer.agentKey, layer.routes] as [ModelRoutingLayer, DraftModelRoute[]]),
  ];
  for (const [layer, routes] of layers) for (const route of routes) {
    const kind = ruleProblem(route, routes);
    if (kind) return { layer, app: route.appType, clientId: route.clientId, kind };
  }
  return null;
}

export function findRuleLayer(draft: RoutingDraft, routeId: string): { layer: ModelRoutingLayer; route: DraftModelRoute } | null {
  const route = draft.routes.find(item => item.clientId === routeId);
  if (route) return { layer: DEFAULT_MODEL_ROUTING_LAYER, route };
  for (const layer of draft.agentLayers || []) {
    const own = layer.routes.find(item => item.clientId === routeId);
    if (own) return { layer: layer.agentKey, route: own };
  }
  return null;
}

// ---- Requests ----

export type RequestRuleTarget = GatewayRuleFocus & { clientId?: string; saved?: boolean };

/** The expanded row and its button use the same destination, including for history. */
export function requestRuleAction(
  event: ModelRouteTrafficEvent, profile: UserModelRoutingResponse, draft: RoutingDraft, saved: RoutingDraft,
): RequestRuleTarget | "market" | null {
  if (event.routeId) {
    const found = findRuleLayer(draft, event.routeId);
    return found && { layer: found.layer, protocol: found.route.appType, clientId: event.routeId };
  }
  if (event.errorCode !== "user_model_route_not_configured") return null;
  const info = trafficAgentInfo(event);
  const agent = profile.agentDetection?.mode === "route" && trafficAgentRouted(info) ? info.agentKey : null;
  const protocol = event.appType;
  const model = event.requestedModel.trim();
  const resolve = ({ routes, agentLayers }: RoutingDraft) => {
    const own = agent && agentLayerFor(agentLayers, agent);
    const rules = effectiveModelRoutes(routes, own, protocol);
    const layer = agent && rules[0]?.layer === "agent" ? agent : DEFAULT_MODEL_ROUTING_LAYER;
    const hit = rules.find(({ route }) => route.requestedModel.trim() === model)
      ?? rules.find(({ route }) => isWildcardModel(route.requestedModel));
    return { layer, protocol, clientId: hit?.route.clientId };
  };
  const target = resolve(draft);
  if (target.clientId) return { ...target, saved: resolve(saved).clientId === target.clientId };
  return suggestedRouteTargets(profile, protocol).length ? target : "market";
}

export function gatewayRefusalKey(code?: string): MessageKey {
  switch (code) {
    case "user_model_route_not_configured": return "gateway.requests.noRule";
    case "tokenswitch_content_policy_blocked": return "gateway.why.blocked";
    case "user_model_route_unauthorized": return "gateway.why.noAccess";
    case "user_model_route_app_unavailable": return "gateway.why.unsupported";
    case "user_model_route_target_unavailable": return "gateway.why.unavailable";
    default: return "gateway.why.refused";
  }
}

export function httpFailureKey(status?: number): MessageKey {
  switch (status) {
    case 400: case 422: return "gateway.why.http.notAccepted";
    case 401: return "gateway.why.http.signIn";
    case 403: return "gateway.why.http.refused";
    case 404: return "gateway.why.http.notFound";
    case 408: case 504: return "gateway.why.http.timeout";
    case 413: return "gateway.why.http.tooLarge";
    case 429: return "gateway.why.http.limited";
    case 503: case 529: return "gateway.why.http.unavailable";
    default: return status && status >= 500 && status < 600 ? "gateway.why.http.error" : "gateway.why.failed";
  }
}

const SKIP_KEYS: Record<Exclude<ModelRouteAttempt["outcome"], "response" | "waiting">, MessageKey> = {
  app_unavailable: "gateway.why.skip.app_unavailable",
  breaker_open: "gateway.why.skip.breaker_open",
  budget_exhausted: "gateway.why.skip.budget_exhausted",
  busy: "gateway.why.skip.busy",
  ingress_rejected: "gateway.why.skip.ingress_rejected",
  missing: "gateway.why.skip.missing",
  model_blocked: "gateway.why.skip.model_blocked",
  offline: "gateway.why.skip.offline",
  unauthorized: "gateway.why.skip.unauthorized",
};

export const attemptSeconds = (attempt: ModelRouteAttempt) => Math.round(attempt.durationMs / 100) / 10;

/** The request log and saved-rule test share the same explanations. A 2xx
 * alone says nothing about how the answer ended. */
export function attemptReason(
  attempt: ModelRouteAttempt, last: boolean, share: UserModelRoutingShare | undefined,
  t: (key: MessageKey, params?: MessageValues) => string,
) {
  const { reason, outcome, statusCode, retries } = attempt;
  if (outcome === "waiting") return t("gateway.why.waiting");
  if (outcome === "breaker_open" && reason === "rate_limited") return t("gateway.why.skip.rate_limited");
  if (retries && is2xx(statusCode)) return t(retries === 1 ? "gateway.why.overloadedRecoveredOnce" : "gateway.why.overloadedRecovered", { n: retries });
  let note: string;
  if (reason === "quota") note = t(share?.myQuota ? "gateway.quota.used" : "gateway.why.quota");
  else if (reason === "no_response") note = t("gateway.why.noResponse", { n: attemptSeconds(attempt) });
  else if (reason === "tools" || reason === "rejected" || reason === "no_model" || reason === "history" || reason === "own_limit") note = t(`gateway.why.${reason}`);
  else if (reason === "busy") note = t("gateway.why.skip.busy");
  else if (!reason && outcome !== "response" && Object.hasOwn(SKIP_KEYS, outcome)) {
    note = t(SKIP_KEYS[outcome]);
    // The other skip texts already say what happened next ("skipped", "not tried").
    if (outcome !== "busy") return note;
  }
  else if (is2xx(statusCode)) return null;
  else if (retries && outcome === "response") note = t(retries === 1 ? "gateway.why.overloadedFailedOnce" : "gateway.why.overloadedFailed", { n: retries });
  else note = t(httpFailureKey(statusCode));
  return last ? note : t("gateway.why.next", { reason: note });
}

/** The tool a request is listed under; null when none was recognised. */
export function requestTool(event: ModelRouteTrafficEvent): AgentKey | null {
  const info = trafficAgentInfo(event);
  return info.conflict ? null : info.agentKey;
}

export function requestFailed(event: ModelRouteTrafficEvent) {
  return event.answerEnd ? answerFailed(event) : event.phase === "interrupted" || trafficEnded(event) && !is2xx(event.statusCode);
}

/** A final refusal still counts even if no Share failed. */
export function requestHadFailure(event: ModelRouteTrafficEvent) {
  return requestFailed(event) || event.attempts.some(attempt => shareAttemptFailed(event, attempt));
}
