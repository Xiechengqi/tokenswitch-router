import assert from "node:assert/strict";
import test from "node:test";
import { interpolate, regionForMessageKey } from "@/lib/i18n";
import en from "@/lib/i18n-catalogs/en/share-market";
import zh from "@/lib/i18n-catalogs/zh-CN/share-market";
import { MAX_USER_MODEL_ROUTES, modelRouteTargets } from "@/lib/model-routing";
import type { AgentKey, ModelRoutingApp, ReplaceUserModelRoutingRequest, UserModelRoute, UserModelRoutingResponse } from "@/lib/types";
import {
  appendToGateway, gatewayAlternative, gatewayGroups, needsAttention, orderedSubscriptions, otherKindInQueue, queueRows,
  saveGateway, subscriptionApp, subscriptionQuota, suggestGateway, unifiedByDefault,
} from "./gateway";
import { DAY, type Subscription } from "./model";

const route = (targetShareId: string, candidates: string[] = [], requestedModel = "*", appType: ModelRoutingApp = "codex"): UserModelRoute =>
  ({ id: appType + requestedModel, appType, requestedModel, targetShareId, candidates, createdAt: "", updatedAt: "" });
const profile = (routes: UserModelRoute[] = [], ids = ["a", "b", "c"]): UserModelRoutingResponse => ({
  enabled: !!routes.length, revision: 7, apiBaseUrl: "https://api.example.com", routes,
  eligibleShares: ids.map(shareId => ({
    shareId, shareName: shareId, subdomain: shareId, apps: ["codex"], access: "shared", freeAccess: false, isOnline: true, directApiUrl: "",
  })),
});
const sub = (id: string, extra: Partial<Subscription> = {}) => ({
  id, shareId: id, shareName: id.toUpperCase(), status: "active", kind: "paid", appType: "codex",
  currentDailyUsd: 10, usedTodayPicos: null, resetsAtMs: DAY, periodEndMs: 3 * DAY, ...extra,
} as Subscription);

test("an empty gateway accepts a single wildcard or a whole queue in one revision", () => {
  const p = profile();
  assert.deepEqual(appendToGateway(p, "codex", ["a", "b", "a"]).input, {
    expectedRevision: 7, routes: [{ appType: "codex", requestedModel: "*", targetShareId: "a", candidates: ["b"] }],
  });
  assert.deepEqual(modelRouteTargets(appendToGateway(p, "codex", ["c"]).route), ["c"]);
  assert.deepEqual(p.routes, []);
});

test("append keeps order, strategy, inaccessible old members and other rules; existing membership is a no-op", () => {
  const original = { ...route("gone", ["c", "a"]), strategy: "balanced" as const };
  const p = profile([original, route("a", [], "gpt"), route("x", [], "*", "claude")]);
  const plan = appendToGateway(p, "codex", ["a", "b"]);
  assert.deepEqual(modelRouteTargets(plan.route), ["gone", "c", "a", "b"]);
  assert.equal(plan.route?.strategy, "balanced");
  assert.deepEqual(plan.input?.routes.map(r => [r.appType, r.requestedModel, r.targetShareId]),
    [["claude", "*", "x"], ["codex", "*", "gone"], ["codex", "gpt", "a"]]);
  assert.equal(appendToGateway(p, "codex", ["c"]).input, undefined);
  assert.equal(appendToGateway(p, "codex", ["x"]).error, "shareMarket.gateway.unavailable");
  assert.deepEqual(original.candidates, ["c", "a"]);
});

test("an exact rule or a tool wildcard is not a default wildcard; never write tool layers", () => {
  const p = profile([route("a", [], "gpt")]);
  p.agentLayers = [{ agentKey: "codex", routes: [route("b")] }];
  const plan = appendToGateway(p, "codex", ["a"]);
  assert.deepEqual(plan.saved, []);
  assert.deepEqual(plan.input?.routes.map(r => r.requestedModel), ["*", "gpt"]);
  assert.ok(plan.input && !("agentLayers" in plan.input));
});

test("enforce the 20-target, default-layer and total limits without partial writes", () => {
  const ids = [..."abcdef", ...Array.from({ length: 14 }, (_, i) => `extra-${i}`)];
  const p = profile([route("a", ids.slice(1))], [...ids, "g"]);
  assert.deepEqual(modelRouteTargets(appendToGateway(profile([], ids), "codex", ids).route), ids);
  assert.equal(appendToGateway(p, "codex", ["g"]).error, "shareMarket.gateway.full");
  assert.equal(appendToGateway(p, "codex", ["e"]).error, undefined);
  const rules = Array.from({ length: MAX_USER_MODEL_ROUTES }, (_, i) => route("a", [], String(i)));
  const full = profile(rules);
  assert.equal(appendToGateway(full, "codex", ["a"]).error, "shareMarket.gateway.limit");
  full.routes = [route("a"), ...rules.slice(1)];
  full.agentLayers = (["codex", "pi", "grok", "opencode"] as AgentKey[]).map(agentKey => ({ agentKey, routes: rules }));
  assert.ok(appendToGateway(full, "codex", ["b"]).input);
  full.routes = rules.slice(1);
  full.agentLayers.push({ agentKey: "agy", routes: [route("a", [], "*", "gemini")] });
  assert.equal(appendToGateway(full, "codex", ["b"]).error, "shareMarket.gateway.limit");
});

test("trial opens direct even with rules; other subscriptions count only the same protocol or any default rule", () => {
  const s = sub("a", { whole: true, fixedModel: "gpt" });
  const p = profile([], ["a", "b"]);
  assert.equal(unifiedByDefault(s, p), true);
  for (const item of p.eligibleShares) item.freeAccess = item.shareId !== "a";
  assert.equal(unifiedByDefault(s, p), false);
  for (const item of p.eligibleShares) item.freeAccess = false;
  p.eligibleShares[1].apps = ["claude"];
  p.agentLayers = [{ agentKey: "codex", routes: [route("a")] }];
  assert.equal(unifiedByDefault(s, p), false);
  p.routes = [route("b", [], "a-model", "claude")];
  assert.equal(unifiedByDefault(s, p), true);
  assert.equal(unifiedByDefault(sub("a", { kind: "trial" }), p), false);
  p.eligibleShares[0].apps = ["claude", "codex"];
  assert.equal(subscriptionApp(sub("a", { appType: "claude" }), p), "claude");
  assert.equal(subscriptionApp(sub("a", { appType: "" }), p), "codex");
});

test("active subscriptions use days left, then remaining quota; dismissal survives departures but not a new purchase", () => {
  const a = sub("a", { usedTodayPicos: "4000000000000" });
  const b = sub("b", { currentDailyUsd: 8 });
  const c = sub("c", { periodEndMs: DAY, currentDailyUsd: 1 });
  const group = orderedSubscriptions([a, sub("past", { status: "ended" }), b, c, sub("waiting", { status: "pending" }),
    sub("trial", { kind: "trial", trialEndsMs: 1 }), sub("whole", { whole: true })], 2, 1_000_000);
  assert.deepEqual(group.map(s => s.id), ["c", "whole", "b", "a"]);
  assert.ok(!suggestGateway([a], [], []));
  assert.ok(suggestGateway([a, b], ["a"], []));
  assert.ok(!suggestGateway([a, b], ["b", "a"], []));
  assert.ok(!suggestGateway([b, a], [], ["c", "b", "a"]));
  assert.ok(suggestGateway([a, { ...b, id: "purchase" }], [], ["a", "b"]));
});

test("the buyer's exhausted quota takes priority over a simultaneous account limit", () => {
  const s = sub("a", { outage: true, overflow: { revision: 0, accountLimited: true }, usedTodayPicos: "10000000000000" });
  assert.equal(subscriptionQuota(s, 0), "exhausted");
  assert.equal(subscriptionQuota({ ...s, usedTodayPicos: "9000000000000" }, 0), "normal");
  assert.equal(subscriptionQuota(s, DAY), "normal");
});

test("only the real queue can announce a switch; skip exhausted, offline and cooling Shares", () => {
  const a = sub("a", { usedTodayPicos: "10000000000000" });
  const offline = sub("a", { outage: true, outageReason: "offline" });
  const p = profile();
  const alt = (s: Subscription, now = 0) => {
    const items = [s, sub("b"), sub("c")];
    const plan = appendToGateway(p, "codex", ["a", "b", "c"]);
    return gatewayAlternative(s, plan, queueRows(p, plan, items, now, 1_000_000), now);
  };
  assert.ok(needsAttention(a, 0) && needsAttention(offline, 0));
  assert.deepEqual(alt(a), { name: "B", automatic: false });
  p.routes = [route("a", ["b", "c"])];
  assert.deepEqual(alt(a), { name: "B", automatic: true });
  assert.equal(alt(a, DAY), undefined);
  assert.equal(alt(sub("a")), undefined);
  p.routes[0].strategy = "balanced";
  assert.equal(alt(offline), undefined);
  p.eligibleShares[1].isOnline = false;
  assert.deepEqual(alt(offline), { name: "C", automatic: true });
  p.routeCooldowns = [{ routeId: p.routes[0].id, targetShareId: "c", remainingSecs: 5, scope: "route" }];
  assert.equal(alt(offline), undefined);
  p.routeCooldowns = [];
  p.routes = [route("c", ["a"])];
  assert.equal(alt(offline), undefined);
});

test("Shares of different makers never share a queue, even on one protocol", () => {
  const by = (category: string) => ({ schemaVersion: 1, category, displayName: category, catalogVersion: "1" });
  const p = profile();
  p.eligibleShares.forEach((item, index) => { item.providerIdentity = by(index < 2 ? "openai" : "xai"); });
  const [a, b, grok] = ["a", "b", "c"].map((id, index) => sub(id, { providerIdentity: by(index < 2 ? "openai" : "xai") }));
  assert.deepEqual(gatewayGroups([a, grok, b], p).map(g => [g.key, g.items.map(s => s.id)]), [["codex:openai", ["a", "b"]]]);
  assert.deepEqual([a, grok].map(s => unifiedByDefault(s, p)), [true, false]);
  p.routes = [route("a")];
  assert.deepEqual([a, b, grok].map(s => unifiedByDefault(s, p)), [true, true, false]);
  assert.ok(otherKindInQueue(grok, p, ["a"]) && !otherKindInQueue(b, p, ["a"]));
  p.routes = [route("c")];
  assert.deepEqual(gatewayGroups([a, b], p), []);
  // A mixed queue somebody built by hand stays theirs.
  assert.ok(!otherKindInQueue(grok, p, ["a", "c"]));
  p.eligibleShares[2].providerIdentity = by("unknown");
  assert.equal(gatewayGroups([a, b], p).length, 1);
});

const conflict = { status: 409, code: "model_routing_revision_conflict" };
test("on conflict append only new choices to the latest revision, preserving a concurrent removal", async () => {
  const writes: ReplaceUserModelRoutingRequest[] = [];
  const latest = { ...profile([route("c"), route("c", [], "model")]), revision: 8 };
  const saved = { ...profile([route("c", ["b"]), route("c", [], "model")]), revision: 9 };
  const result = await saveGateway(profile([route("a")]), "codex", ["a", "b"], {
    read: async () => latest,
    replace: async input => {
      writes.push(input);
      if (writes.length === 1) throw conflict;
      return saved;
    },
  });
  assert.equal(result.profile, saved);
  assert.deepEqual(writes.map(input => input.expectedRevision), [7, 8]);
  assert.deepEqual(writes[1].routes.map(modelRouteTargets), [["c", "b"], ["c"]]);
});

test("retry once only, skip an already completed edit and never retry an unrelated 409", async () => {
  let reads = 0, writes = 0;
  const api = {
    read: async () => { reads++; return profile(); },
    replace: async () => { writes++; throw conflict; },
  };
  assert.equal((await saveGateway(profile(), "codex", ["b"], api)).error, "shareMarket.gateway.conflict");
  assert.deepEqual([reads, writes], [1, 2]);
  const already = profile([route("b")]);
  assert.equal((await saveGateway(profile(), "codex", ["b"], { ...api, read: async () => already })).profile, already);
  assert.equal(writes, 3);
  await assert.rejects(saveGateway(profile(), "codex", ["a"], { ...api, replace: async () => { throw { status: 409, code: "other" }; } }));
  assert.equal(reads, 1);
});

test("both Share Market catalogs name the queue position and actual replacement", () => {
  assert.equal(regionForMessageKey("shareMarket.gateway.connected"), "share-market");
  for (const catalog of [zh, en]) {
    assert.match(interpolate(catalog["shareMarket.gateway.connected"], { position: 2 }), /2/);
    assert.match(interpolate(catalog["shareMarket.gateway.automatic"], { name: "original-share" }), /original-share/);
    assert.ok(catalog["shareMarket.gateway.conflict"]);
  }
  assert.equal(zh["shareMarket.gateway.batch"], "合用一个地址");
  assert.equal(en["shareMarket.gateway.batch"], "Use one address");
});

test("known account downtime preserves the buyer's own exhausted quota priority", () => {
  const s = sub("a", { outage: true, outageReason: "account", overflow: { revision: 1, accountUnavailable: true }, usedTodayPicos: "10000000000000" });
  assert.equal(subscriptionQuota(s, 0), "exhausted");
  assert.equal(subscriptionQuota({ ...s, overflow: { revision: 1, accountUnavailable: false } }, 0), "normal");
});

test("joining an expiring wildcard preserves the strategy and appends only in saved order", () => {
  const p = profile([{ ...route("a", ["b"]), strategy: "expiring" }]);
  p.eligibleShares[2].appCapabilities = [{ app: "codex", expiries: { "*": { known: true, rank: -1 } } }];
  const plan = appendToGateway(p, "codex", ["c"]);
  assert.equal(plan.input?.routes[0].strategy, "expiring");
  assert.deepEqual(modelRouteTargets(plan.input?.routes[0]), ["a", "b", "c"]);
  assert.deepEqual(queueRows(p, plan, [], 0, 1_000_000).map(row => row.id), ["c", "a", "b"]);
});
