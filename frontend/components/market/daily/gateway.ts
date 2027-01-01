import type { MessageKey } from "@/lib/i18n";
import {
  applyModelRouteCommand, canonicalModelRoutes, isWildcardModel, MAX_TOTAL_MODEL_ROUTES,
  modelRouteTargets, preferredModelRoutingApp, sharesForProtocol, totalModelRouteCount, type DraftModelRoute,
} from "@/lib/model-routing";
import { routingDrafts } from "@/lib/model-routing-session";
import { routeTargetViews, type RouteTargetState } from "@/lib/model-routing-view";
import { primaryShareAccountApp } from "@/lib/share-app";
import type { ModelRoutingApp, ReplaceUserModelRoutingRequest, UserModelRoutingResponse as Profile } from "@/lib/types";
import { continuationReason, dailyQuotaState, DAY, family, type Subscription } from "./model";

export function subscriptionApp(s: Subscription, profile: Profile) {
  const share = profile.eligibleShares.find(item => item.shareId === s.shareId);
  return primaryShareAccountApp([s.appType]) ?? (share && preferredModelRoutingApp(share));
}

/** One queue answers every model name, so another maker's Share must not join it: Grok would answer for GPT. */
function sameKind(s: Subscription, share?: Profile["eligibleShares"][number]) {
  const kind = share?.providerIdentity?.category;
  return !kind || kind === "unknown" || share.shareId === s.shareId || kind === family(s);
}

export const otherKindInQueue = (s: Subscription, profile: Profile, saved: string[]) => !saved.includes(s.shareId)
  && saved.some(id => !sameKind(s, profile.eligibleShares.find(item => item.shareId === id)));

export function unifiedByDefault(s: Subscription, profile: Profile) {
  const app = subscriptionApp(s, profile);
  if (s.kind === "trial" || !app || otherKindInQueue(s, profile, appendToGateway(profile, app, []).saved)) return false;
  // A public free Share is open to everyone, so it does not make a second purchase.
  return profile.routes.length > 0 || sharesForProtocol(profile.eligibleShares, app)
    .filter(item => item.shareId === s.shareId || (!item.freeAccess && sameKind(s, item))).length >= 2;
}

/** Subscriptions that can stand in for each other: same protocol, same maker. */
export function gatewayGroups(active: Subscription[], profile: Profile) {
  const groups = new Map<string, { key: string; app: ModelRoutingApp; items: Subscription[] }>();
  for (const s of active) {
    const app = subscriptionApp(s, profile);
    if (!app) continue;
    const key = `${app}:${family(s)}`;
    groups.set(key, { key, app, items: [...(groups.get(key)?.items ?? []), s] });
  }
  return [...groups.values()].filter(({ app, items }) =>
    items.length >= 2 && !items.some(s => otherKindInQueue(s, profile, appendToGateway(profile, app, []).saved)));
}

type Plan = {
  route?: DraftModelRoute;
  saved: string[];
  input?: ReplaceUserModelRoutingRequest;
  error?: MessageKey;
};

/** One command for the whole selection. A failed batch never leaves a partial queue. */
export function appendToGateway(profile: Profile, app: ModelRoutingApp, ids: string[]): Plan {
  const routes = routingDrafts(profile);
  const route = routes.find(r => r.appType === app && isWildcardModel(r.requestedModel));
  const saved = modelRouteTargets(route);
  const shareIds = [...new Set([...saved, ...ids])];
  if (shareIds.length === saved.length) return { route, saved };
  const result = applyModelRouteCommand(routes, {
    kind: "set_default_targets", appType: app, clientId: `new:${app}`, shareIds,
  }, { eligibleShares: profile.eligibleShares, savedRoutes: routes, baseRevision: profile.revision });
  if (result.error) {
    const code = result.error.code;
    return { route, saved, error: code === "too_many_targets" ? "shareMarket.gateway.full"
      : code === "too_many_routes" ? "shareMarket.gateway.limit" : "shareMarket.gateway.unavailable" };
  }
  if (totalModelRouteCount(result.routes, profile.agentLayers) > MAX_TOTAL_MODEL_ROUTES) {
    return { route, saved, error: "shareMarket.gateway.limit" };
  }
  return {
    route: result.routes.find(r => r.appType === app && isWildcardModel(r.requestedModel)), saved,
    // Omitting agentLayers leaves every tool's rules untouched, even unknown ones.
    input: { expectedRevision: profile.revision, routes: canonicalModelRoutes(result.routes) },
  };
}

export async function saveGateway(profile: Profile, app: ModelRoutingApp, ids: string[], api: {
  read: () => Promise<Profile>; replace: (input: ReplaceUserModelRoutingRequest) => Promise<Profile>;
}): Promise<{ profile: Profile; error?: MessageKey }> {
  for (let attempt = 0; ; attempt++) {
    const { input, error, saved } = appendToGateway(profile, app, ids);
    if (!input) return { profile, error };
    try {
      return { profile: await api.replace(input) };
    } catch (reason) {
      const e = reason as { status?: number; code?: string };
      if (e?.status !== 409 || (e.code && e.code !== "model_routing_revision_conflict")) throw reason;
      if (attempt) return { profile, error: "shareMarket.gateway.conflict" };
      // Do not restore a queue member another editor deliberately removed.
      ids = ids.filter(id => !saved.includes(id));
      profile = await api.read();
    }
  }
}

export function subscriptionQuota(s: Subscription, now: number) {
  if (s.status !== "active" || s.whole || !(s.resetsAtMs > now)) return "normal";
  const quota = dailyQuotaState(s.usedTodayPicos, s.currentDailyUsd);
  return !s.outage || (continuationReason(s) === "account" && quota === "exhausted") ? quota : "normal";
}

export function needsAttention(s: Subscription, now: number) {
  return s.outage || subscriptionQuota(s, now) === "exhausted"
    || (s.status === "active" && s.nextDailyUsd > 0 && s.renewal?.needsConfirmation && !s.renewal.declined);
}

function remainingQuota(s: Subscription, now: number, trialUsdMicros: number) {
  if (s.whole) return Infinity;
  const trial = s.kind === "trial";
  const quota = trial ? trialUsdMicros / 1e6 : s.currentDailyUsd;
  const spent = trial || s.resetsAtMs > now ? Number(s.usedTodayPicos) / 1e12 : 0;
  return Math.max(0, quota - spent);
}

export function orderedSubscriptions(items: Subscription[], now: number, trialUsdMicros: number) {
  const days = (s: Subscription) => Math.ceil(((s.trialEndsMs ?? s.periodEndMs ?? Infinity) - now) / DAY);
  return items.filter(s => s.status === "active" && days(s) > 0).sort((a, b) =>
    days(a) - days(b) || remainingQuota(b, now, trialUsdMicros) - remainingQuota(a, now, trialUsdMicros));
}

export function suggestGateway(items: Subscription[], saved: string[], dismissed: string[]) {
  return new Set(items.map(s => s.shareId)).size >= 2 && items.some(s => !saved.includes(s.shareId))
    && items.some(s => !dismissed.includes(s.id));
}

export function queueRows(profile: Profile, plan: Plan, items: Subscription[], now: number, trialUsdMicros: number) {
  if (!plan.route) return [];
  return routeTargetViews(profile, plan.route).map(target => {
    const s = items.find(item => item.shareId === target.shareId && item.status === "active");
    const state: RouteTargetState | "exhausted" = s?.outage ? (s.outageReason === "offline" ? "offline" : "unavailable")
      : s && remainingQuota(s, now, trialUsdMicros) === 0 ? "exhausted" : target.state;
    return { id: target.shareId, name: s?.shareName || target.share?.shareName || target.share?.subdomain || target.shareId, state };
  });
}

/** Only name a replacement when the saved order and current availability identify it. */
export function gatewayAlternative(s: Subscription, plan: Plan, rows: ReturnType<typeof queueRows>, now: number) {
  if (!(s.outage && s.outageReason === "offline") && subscriptionQuota(s, now) !== "exhausted") return;
  const ready = rows.filter(r => r.state === "ready");
  const first = ready[0];
  if (!first) return;
  const from = plan.saved.indexOf(s.shareId);
  const to = plan.saved.indexOf(first.id);
  if (from < 0 || to < 0) return { name: first.name, automatic: false };
  // A wildcard with model-specific quotas can pick a different Share per request.
  const onlyChoice = ready.filter(r => plan.saved.includes(r.id)).length === 1;
  if (plan.route?.strategy === "expiring" ? onlyChoice : from < to && (plan.route?.strategy !== "balanced" || onlyChoice)) {
    return { name: first.name, automatic: true };
  }
}
