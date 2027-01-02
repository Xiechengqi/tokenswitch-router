import assert from "node:assert/strict";
import test from "node:test";
import { interpolate, type MessageKey, type MessageValues } from "./i18n";
import { messages } from "./i18n-all";
import { hrefWithConsumedModelRouteDeepLink, moveModelRouteTarget, supportedRoutingLayers, type DraftModelRoute } from "./model-routing";
import {
  attemptReason, copyRulesForLayer, findRuleLayer, firstRoutingProblem, fixedAnswerModel, mixedAnswerModels, protocolOutlet, quotaMeters, requestHadFailure, requestTool, routeTargetViews, sampleRouteModel,
  gatewayDeepLink, gatewayToolList, moveGatewayTool, requestRuleAction, requestedModelSuggestions, routingEdits, suggestedRouteTargets, suggestedRuleBackup, targetCooldown, toggleGatewayTool, visibleLayerProtocols, type RoutingDraft,
} from "./model-routing-view";
import type { ModelRouteCooldown, ModelRouteTrafficEvent, UserModelRoutingResponse, UserModelRoutingShare } from "./types";

test("gateway tools default to four on missing or corrupt preferences and accept an empty list", () => {
  const supported = supportedRoutingLayers([]);
  for (const value of [undefined, null, "codex", {}, ["pi", 1]]) {
    assert.deepEqual(gatewayToolList(value, supported, []).order, ["claude-code", "codex", "grok", "agy"]);
  }
  assert.deepEqual(gatewayToolList([], supported, []).order, []);
  const list = gatewayToolList(["pi", "unknown", "default", "pi", "workbuddy", "codex"], supported, []);
  assert.deepEqual(list.order, ["pi", "codex"]);
  assert.deepEqual(list.options.map(o => o.key), ["claude-code", "codex", "grok", "agy", "opencode", "pi"]);
  assert.deepEqual(list.options.filter(o => o.checked).map(o => o.key), ["codex", "pi"]);
});

test("tools with rules stay checked, other tools can be hidden, appended and reordered", () => {
  const supported = supportedRoutingLayers([{ agentKey: "workbuddy" }]);
  const own = ["pi", "grok", "workbuddy"] as const;
  const list = gatewayToolList(["pi", "codex"], supported, own);
  assert.deepEqual(list.order, ["pi", "codex", "grok", "workbuddy"]);
  assert.deepEqual(list.options.filter(o => o.locked && o.checked).map(o => o.key), ["grok", "pi", "workbuddy"]);
  assert.equal(toggleGatewayTool(list, "pi"), list.order);
  assert.equal(toggleGatewayTool(list, "freehand"), list.order);
  const hidden = gatewayToolList(toggleGatewayTool(list, "codex"), supported, own);
  assert.deepEqual(hidden.order, ["pi", "grok", "workbuddy"]);
  const added = toggleGatewayTool(hidden, "codex");
  assert.deepEqual(added, ["pi", "grok", "workbuddy", "codex"]);
  assert.deepEqual(gatewayToolList(moveModelRouteTarget(added, 2, 0), supported, own).order, ["workbuddy", "pi", "grok", "codex"]);
});

test("an unchecked open tool comes last only until the user switches away or checks it", () => {
  const supported = supportedRoutingLayers([]);
  const saved = ["codex"];
  const list = gatewayToolList(saved, supported, ["grok"], "pi");
  assert.deepEqual(list.visible, ["codex", "grok", "pi"]);
  assert.deepEqual(list.order, ["codex", "grok"]);
  assert.deepEqual(list.options.find(o => o.key === "pi"), { key: "pi", checked: false, locked: false });
  assert.deepEqual(gatewayToolList(saved, supported, ["grok"], "codex").visible, list.order);
  assert.deepEqual(toggleGatewayTool(list, "agy"), ["codex", "grok", "agy"]);

  const pinned = gatewayToolList(toggleGatewayTool(list, "pi"), supported, ["grok"], "pi");
  assert.deepEqual(pinned.order, list.visible);
  assert.equal(pinned.options.find(o => o.key === "pi")?.checked, true);
  assert.deepEqual(gatewayToolList(pinned.order, supported, ["grok"], "default").visible, list.visible);
  assert.deepEqual(gatewayToolList(toggleGatewayTool(pinned, "pi"), supported, ["grok"], "default").visible, list.order);
});

test("sorting saves checked tools and tools with rules, adding a temporary row only when it moves", () => {
  const list = gatewayToolList(["codex"], supportedRoutingLayers([]), ["grok"], "pi");
  assert.deepEqual(moveGatewayTool(list, 0, 1), ["grok", "codex"]);
  assert.deepEqual(moveGatewayTool(list, 0, 2), ["grok", "codex"]);
  assert.deepEqual(moveGatewayTool(list, 1, 2), ["codex", "grok"]);
  assert.deepEqual(moveGatewayTool(list, 2, 1), ["codex", "pi", "grok"]);
  assert.deepEqual(moveGatewayTool(list, 2, 2), list.order);
});

const share = (shareId: string, extra: Partial<UserModelRoutingShare> = {}): UserModelRoutingShare => ({
  shareId, shareName: shareId, subdomain: shareId, directApiUrl: "", access: "owner", freeAccess: false, isOnline: true, apps: ["codex"], ...extra,
});
const left = (percent: number, upstreamModel?: string) => ({ appCapabilities: [{ app: "codex", kind: "x",
  quota: { status: "ok", tiers: [{ name: "five_hour", utilization: 100 - percent }] },
  ...(upstreamModel ? { modelPolicy: { mode: "single", upstreamModel } } : {}) }] }) as unknown as Partial<UserModelRoutingShare>;
const rule = (clientId: string, requestedModel: string, targetShareId: string, candidates: string[] = []): DraftModelRoute =>
  ({ clientId, appType: "codex", requestedModel, targetShareId, candidates });
const profile = (eligibleShares: UserModelRoutingShare[], extra: Partial<UserModelRoutingResponse> = {}) =>
  ({ enabled: true, revision: 1, apiBaseUrl: "", routes: [], agentLayers: [], eligibleShares, ...extra }) as UserModelRoutingResponse;
const event = (extra: Partial<ModelRouteTrafficEvent>) => ({ sequence: "1", appType: "codex", requestedModel: "m", startedAt: new Date().toISOString(),
  phase: "complete", statusCode: 200, matchedWildcard: false, continuedSearch: false, attempts: [], ...extra }) as ModelRouteTrafficEvent;

test("gateway links wait for login, select the protocol once and leave drafts and unrelated parameters alone", () => {
  const draft: RoutingDraft = { routes: [rule("r", "m", "a")], agentLayers: [] };
  const before = structuredClone(draft);
  const search = "protocol=claude&tool=claude-code&keep=1";
  assert.equal(gatewayDeepLink(search, null), null);
  assert.deepEqual(gatewayDeepLink(search, draft), { shareId: null, focus: { protocol: "claude", layer: "claude-code" } });
  for (const protocol of ["claude", "codex", "gemini"]) {
    assert.deepEqual(gatewayDeepLink(`protocol=${protocol}`, draft)?.focus, { protocol, layer: "default" });
  }
  for (const tool of ["unknown", "codex"]) {
    assert.deepEqual(gatewayDeepLink(`protocol=claude&tool=${tool}`, draft)?.focus, { protocol: "claude", layer: "default" });
  }
  for (const invalid of ["protocol=wrong&tool=pi", "tool=pi", "protocol="]) {
    assert.deepEqual(gatewayDeepLink(invalid, draft), { shareId: null, focus: null });
    assert.equal(hrefWithConsumedModelRouteDeepLink(`/gateway/?${invalid}&keep=1#requests`), "/gateway/?keep=1#requests");
  }
  const add = search + "&action=add-route&shareId=demo";
  assert.deepEqual(gatewayDeepLink(add, draft), { shareId: "demo", focus: null });
  for (const query of [search, add]) {
    const next = hrefWithConsumedModelRouteDeepLink(`/gateway/?${query}`);
    assert.equal(next, "/gateway/?keep=1");
    assert.equal(gatewayDeepLink(new URL(next, "https://router.test").search, draft), null);
  }
  assert.deepEqual(draft, before);
});

test("a link and Set up a rule both open the missing API with or without existing default rules", () => {
  const data = profile([share("a"), share("b", { apps: ["claude"] })]);
  const row = event({ appType: "claude", statusCode: 404, errorCode: "user_model_route_not_configured" });
  for (const routes of [[], [rule("codex", "*", "a")]]) {
    const draft = { routes, agentLayers: [] };
    const focus = gatewayDeepLink("protocol=claude", draft)?.focus;
    assert.deepEqual(focus, { layer: "default", protocol: "claude" });
    assert.deepEqual(requestRuleAction(row, data, draft, draft), { ...focus, clientId: undefined });
  }
});

test("setup focuses Create rules on an empty gateway and the per-API button once a default rule exists", async () => {
  const { readFileSync } = await import("node:fs");
  const panel = readFileSync(new URL("../components/dashboard/model-hub-panel.tsx", import.meta.url), "utf8");
  assert.match(panel, /const nothingYet = !routes\.length && !agentKey;/);
  const guide = panel.slice(panel.indexOf("nothingYet ?"), panel.indexOf('t("gateway.start.hint")'));
  assert.match(guide, /<Button\b[^>]*id=\{RULE_SETUP_ID\}[\s\S]*?gateway\.start\.action/);
  assert.match(panel, /gateway\.start\.hint[\s\S]*?: <>[\s\S]*?<ModelHubRuleSetup\b/);
  assert.match(panel, /getElementById\(clientId \? modelRouteEditorId\(clientId\) : RULE_SETUP_ID\)/);
});

test("missing requests use the current per-API layer, then a case-sensitive exact match before *", () => {
  const row = event({ errorCode: "user_model_route_not_configured", statusCode: 404, requestedModel: " Model ", agentKey: "pi" });
  const defaults = [rule("fallback", "*", "a"), rule("exact", "Model", "a")];
  const draft: RoutingDraft = { routes: defaults, agentLayers: [{ agentKey: "pi", routes: [rule("own", "model", "a")] }] };
  const choose = (extra: Partial<ModelRouteTrafficEvent> = {}, mode: "route" | "observe" | "off" = "route", saved = draft) =>
    requestRuleAction({ ...row, ...extra }, profile([share("a")], { agentDetection: { mode, ruleset: "" } }), draft, saved);
  assert.deepEqual(choose(), { layer: "pi", protocol: "codex", clientId: undefined }, "no default fallback on a strict miss");
  const exact = { layer: "default", protocol: "codex", clientId: "exact", saved: true };
  for (const extra of [{ conflict: true }, { observed: true }, { agentKey: null }, { agentKey: undefined }]) {
    assert.deepEqual(choose(extra), exact);
  }
  for (const mode of ["observe", "off"] as const) assert.deepEqual(choose({}, mode), exact);
  assert.equal(choose({ errorCode: "user_model_route_unauthorized" }), null);
  const own = draft.agentLayers![0];
  own.routes.unshift(rule("all", "*", "a"));
  assert.deepEqual(choose(), { layer: "pi", protocol: "codex", clientId: "all", saved: true });
  assert.deepEqual(choose({ requestedModel: "model" }), { layer: "pi", protocol: "codex", clientId: "own", saved: true });
  own.routes = [{ ...own.routes[0], appType: "gemini" }];
  assert.deepEqual(choose(), exact);
  assert.deepEqual(choose({}, "route", { routes: [], agentLayers: [] }), { ...exact, saved: false });
  assert.deepEqual(choose({ requestedModel: "Model-X" }), { ...exact, clientId: "fallback" });
});

test("an account cooldown covers every rule of its protocol, a route cooldown only its own", () => {
  const routes = [{ id: "r", appType: "codex" as const, requestedModel: "*", targetShareId: "a", createdAt: "", updatedAt: "" }];
  const at = (scope: "account" | "route") => profile([share("a")], { routes, routeCooldowns: [{ routeId: "r", targetShareId: "a", remainingSecs: 60, scope }] });
  assert.ok(targetCooldown(at("account"), "codex", "new:1", "a"));
  assert.equal(targetCooldown(at("account"), "claude", "new:1", "a"), undefined);
  assert.equal(targetCooldown(at("route"), "codex", "new:1", "a"), undefined);
  assert.ok(targetCooldown(at("route"), "codex", "r", "a"));
  const held = { routeId: "r", targetShareId: "a", remainingSecs: 1800, scope: "account", reason: "rate_limited", resetsAtMs: 1_800_000_000_000 } as const;
  assert.equal(targetCooldown({ ...at("account"), routeCooldowns: [held] }, "codex", "new:1", "a")?.resetsAtMs, held.resetsAtMs);
  assert.equal(targetCooldown(at("account"), "codex", "r", "a")?.resetsAtMs, undefined);
});

test("upstream limits distinguish a skipped Share, an old pause and a forwarded 429", () => {
  const old = { targetShareId: "a", position: 0, outcome: "breaker_open", durationMs: 0 } as const;
  const skipped = { ...old, reason: "rate_limited" } as const;
  const response = { ...old, outcome: "response", statusCode: 429 } as const;
  for (const locale of ["en", "zh-CN"] as const) {
    const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
    assert.equal(attemptReason(skipped, false, undefined, t), locale === "en" ? "Still at the upstream limit, skipped" : "上游限额还没恢复，跳过");
    assert.equal(attemptReason(old, true, undefined, t), t("gateway.why.skip.breaker_open"));
    assert.equal(attemptReason(response, true, undefined, t), locale === "en" ? "Upstream limit reached" : "达到上游限额");
    assert.equal(attemptReason({ ...response, reason: "busy" }, true, undefined, t), t("gateway.why.skip.busy"));
  }
  assert.equal(requestHadFailure(event({ attempts: [skipped] })), false);
  assert.equal(requestHadFailure(event({ attempts: [response] })), true);
});

test("a tool follows the default rules per API until it has its own", () => {
  const data = profile([share("a"), share("b", { isOnline: false }), share("c")]);
  const draft: RoutingDraft = { routes: [rule("d", "*", "b", ["a"])], agentLayers: [{ agentKey: "codex", routes: [rule("o", "gpt", "c")] }] };
  const grok = protocolOutlet(data, draft, "grok", "codex");
  assert.equal(grok.inherited, true);
  assert.equal(grok.current?.shareId, "a", "the offline first choice is passed over");
  const codex = protocolOutlet(data, draft, "codex", "codex");
  assert.equal(codex.inherited, false);
  assert.deepEqual([codex.rules.length, codex.wildcard, codex.current], [1, null, null], "own rules never fall back to the default ones");
});

test("a tool lists the APIs it speaks plus any other that already holds rules", () => {
  const draft = (routes: DraftModelRoute[]): RoutingDraft => ({ routes: [], agentLayers: [{ agentKey: "workbuddy", routes }] });
  assert.deepEqual(visibleLayerProtocols(draft([]), "workbuddy"), ["codex"]);
  assert.deepEqual(visibleLayerProtocols(draft([{ ...rule("g", "*", "a"), appType: "gemini" }]), "workbuddy"), ["codex", "gemini"]);
  assert.deepEqual(visibleLayerProtocols(draft([]), "default"), ["claude", "codex", "gemini"]);
});

test("suggested Shares are online, pass the model through and have the most quota", () => {
  const data = profile([share("low", left(5)), share("high", left(90)), share("fixed", left(99, "x")), share("off", { ...left(100), isOnline: false }), share("unknown"), share("claude", { apps: ["claude"] })]);
  assert.deepEqual(suggestedRouteTargets(data, "codex", 9), ["high", "unknown", "low", "fixed"]);
  assert.deepEqual(suggestedRouteTargets(null, "codex"), []);
});

const daily = { limitUsd: 20, usedPicos: "7700000000000", resetsAtMs: Date.UTC(2030, 0, 2), exhausted: false, subscriptionId: "sub" };

const provider = { schemaVersion: 1, familyId: "family.openai", category: "openai", displayName: "OpenAI", catalogVersion: "1" };
const personal = (id: string, extra: Partial<UserModelRoutingShare> = {}) => share(id, { providerIdentity: provider, ...extra });

test("backup links wait for a profile, expand only affected draft rules, and never run add-route", () => {
  const draft: RoutingDraft = {
    routes: [rule("default", "*", "down")],
    agentLayers: [{ agentKey: "codex", routes: [rule("exact", "edited", "down"), rule("rest", "*", "up"), rule("new", "m", "")] }],
  };
  const before = structuredClone(draft);
  const data = profile([personal("down", { isOnline: false }), personal("up"), personal("other")]);
  const query = "protocol=codex&tool=codex&add=other&keep=x";
  assert.equal(gatewayDeepLink(query, null), null);
  const focus = { layer: "codex", protocol: "codex", add: "other", expand: ["exact"] };
  assert.deepEqual(gatewayDeepLink(query, draft, data), { shareId: null, focus });
  assert.deepEqual(gatewayDeepLink(query + "&action=add-route&shareId=up", draft, data), { shareId: null, focus });
  assert.deepEqual(gatewayDeepLink("protocol=codex&add=other", draft, data)?.focus?.expand, ["default"]);
  assert.equal(gatewayDeepLink("add=other", draft, data)?.focus, null);
  assert.equal(gatewayDeepLink("protocol=codex&add=" + "a".repeat(63), draft, data)?.focus?.add, "a".repeat(63));
  for (const bad of ["", "%20other", "other%0A", "a.b", "a%26b", "a".repeat(64), "other&add=up"]) {
    const input = query.replace("other", bad);
    assert.equal(gatewayDeepLink(input, draft, data)?.focus?.add, undefined);
    assert.equal(hrefWithConsumedModelRouteDeepLink(`/gateway/?${input}#tab`), "/gateway/?keep=x#tab");
  }
  assert.equal(hrefWithConsumedModelRouteDeepLink(`/gateway/?${query}`), "/gateway/?keep=x");
  data.eligibleShares[0].isOnline = true;
  assert.deepEqual(gatewayDeepLink(query, draft, data)?.focus?.expand, []);
  assert.deepEqual(draft, before);
});

test("a backup must be a personal, ready Share of a known matching provider family", () => {
  const down = personal("down", { isOnline: false });
  const route = rule("r", "*", "down");
  const custom = { ...provider, category: "custom" };
  const eligible = [
    down, personal("different", { providerIdentity: { ...provider, familyId: "another" } }),
    share("unknown"), personal("custom", { providerIdentity: custom }), personal("other-api", { apps: ["claude"] }),
    personal("offline", { isOnline: false }), personal("maintenance", { maintenance: true }),
    personal("spent", { myQuota: { ...daily, exhausted: true } }), personal("free", { access: "free", freeAccess: true }),
    personal("cooling"), personal("account"),
  ];
  const data = profile(eligible, {
    routes: [{ ...route, id: "other", createdAt: "", updatedAt: "" }],
    routeCooldowns: [
      { routeId: "r", targetShareId: "cooling", scope: "route", remainingSecs: 10 },
      { routeId: "other", targetShareId: "account", scope: "account", remainingSecs: 20 },
    ],
  });
  assert.equal(suggestedRuleBackup(data, route), undefined);
  const good = personal("allowed", { access: "shared" });
  const withGood = { ...data, eligibleShares: [...eligible, good] };
  for (const name of [...eligible.map(s => s.subdomain), "missing", "someone-elses", "a&b"]) {
    assert.equal(suggestedRuleBackup(withGood, route, name), good, name);
  }
  for (const providerIdentity of [custom, undefined]) {
    assert.equal(suggestedRuleBackup(profile([{ ...down, providerIdentity }, good]), route), undefined);
  }
  assert.equal(suggestedRuleBackup(withGood, rule("r", "*", "different", ["down"])), undefined);
  assert.equal(suggestedRuleBackup(withGood, rule("r", "*", "gone", ["down"])), good);
});

test("a backup is offered only while a nonempty queue has no usable Share and room for another", () => {
  const route = rule("r", "*", "a");
  const other = personal("other");
  const held: ModelRouteCooldown = { routeId: "r", targetShareId: "a", scope: "account", reason: "rate_limited", remainingSecs: 90 };
  const data = profile([personal("a"), other, personal("third")], { routeCooldowns: [held] });
  assert.equal(suggestedRuleBackup(data, route), other);
  assert.equal(suggestedRuleBackup(data, rule("r", "*", "")), undefined);
  assert.equal(suggestedRuleBackup(data, rule("r", "*", "a", ["other"]), "other"), undefined);
  assert.equal(suggestedRuleBackup(data, rule("r", "*", "a", Array.from({ length: 19 }, (_, i) => `missing-${i}`))), undefined);
  for (const reason of ["unfinished", "no_response"] as const) {
    assert.equal(suggestedRuleBackup({ ...data, routeCooldowns: [{ ...held, reason, scope: "route" }] }, route), undefined);
  }
  assert.equal(suggestedRuleBackup(profile([personal("a", { myQuota: { ...daily, exhausted: true } }), other]), route), other);
  assert.equal(suggestedRuleBackup(profile([personal("a"), other]), route), undefined);
});

test("backup order is subdomain from the link, same answer, remaining quota, then stable name", () => {
  const route = rule("r", "*", "a");
  const a = personal("a", { isOnline: false, ...left(1, "fixed") });
  const named = personal("id", { subdomain: "linked", ...left(99) });
  const low = personal("low", left(10, "fixed"));
  const first = personal("z", { subdomain: "alpha", ...left(75, "fixed") });
  const second = personal("b", { subdomain: "beta", ...left(75, "fixed") });
  const shares = [a, low, second, named, first];
  for (const list of [shares, [...shares].reverse()]) {
    const data = profile(list);
    assert.equal(suggestedRuleBackup(data, route), first);
    assert.equal(suggestedRuleBackup(data, route, "id"), first);
    assert.equal(suggestedRuleBackup(data, route, "linked"), named);
    assert.equal(suggestedRuleBackup(data, { ...route, requestedModel: "fixed" }), named);
  }
  assert.equal(suggestedRuleBackup(profile([a, low, named]), route), low);
});

test("only a live Share held by a route failure or sign-in failure is a last resort", () => {
  const failure: ModelRouteCooldown = { routeId: "r", targetShareId: "a", remainingSecs: 40, scope: "route", reason: "failure" };
  const outlet = (cooldown: ModelRouteCooldown, primary = share("a"), backup = false) =>
    protocolOutlet(profile([primary, share("b")], { routeCooldowns: [cooldown] }),
      { routes: [rule("r", "*", "a", backup ? ["b"] : [])], agentLayers: [] }, "default", "codex");
  const only = outlet(failure);
  assert.equal(only.current, null);
  assert.equal(only.lastResort?.shareId, "a");
  assert.equal(only.targets[0].state, "cooling");
  assert.equal(outlet({ ...failure, scope: "account", reason: "unauthorized", remainingSecs: 0 }).lastResort?.shareId, "a");
  for (const reason of ["rate_limited", "offline", "failure", undefined] as const) {
    assert.equal(outlet({ ...failure, scope: "account", reason }).lastResort, null);
  }
  // A finished wait is retried by the next request, unless one is testing it now.
  for (const reason of ["rate_limited", "offline"] as const) {
    const due = { ...failure, scope: "account", reason, remainingSecs: 0 } as const;
    assert.equal(outlet(due).lastResort?.shareId, "a");
    assert.equal(outlet({ ...due, probing: true }).lastResort, null);
    assert.equal(outlet(due, share("a", { isOnline: false })).lastResort, null);
  }
  const both = protocolOutlet(profile([share("a"), share("b")], { routeCooldowns: [failure,
    { ...failure, targetShareId: "b", scope: "account", reason: "rate_limited", remainingSecs: 0 }] }),
    { routes: [rule("r", "*", "a", ["b"])], agentLayers: [] }, "default", "codex");
  assert.equal(both.lastResort?.shareId, "b", "the finished wait goes before a running one, as in the preview");
  assert.equal(outlet(failure, share("a", { isOnline: false })).lastResort, null);
  assert.equal(outlet(failure, share("a", { myQuota: { ...daily, exhausted: true } })).lastResort, null);
  const withBackup = outlet(failure, share("a"), true);
  assert.equal(withBackup.current?.shareId, "b");
  assert.equal(withBackup.lastResort, null);
});

test("new rules use the tighter of the daily quota and every official window, with empty Shares last", () => {
  const data = profile([
    share("empty", { ...left(99), myQuota: { ...daily, exhausted: true } }),
    share("official", { ...left(25), myQuota: daily }),
    share("daily", { ...left(90), myQuota: daily }),
    share("more", left(70)), share("some", left(45)), share("fixed", left(100, "fixed")),
  ]);
  assert.deepEqual(suggestedRouteTargets(data, "codex", 6), ["more", "daily", "some", "official", "fixed", "empty"]);
});

test("my quota takes precedence over unfinished answers, after offline and real cooldowns", () => {
  const a = share("a", { myQuota: { ...daily, exhausted: true } });
  const draft = { routes: [rule("r", "*", "a", ["b"])], agentLayers: [] };
  const outlet = (primary: UserModelRoutingShare, reason?: "failure" | "unfinished") =>
    protocolOutlet(profile([primary, share("b")], { routeCooldowns: reason ?
      [{ routeId: "r", targetShareId: "a", remainingSecs: 42, scope: "route", reason }] : [] }), draft, "default", "codex");
  assert.equal(outlet(a).current?.shareId, "b");
  assert.equal(outlet(a, "unfinished").targets[0].state, "exhausted");
  assert.equal(outlet(a, "failure").targets[0].state, "cooling");
  assert.equal(outlet({ ...a, isOnline: false }).targets[0].state, "offline");
  const only = protocolOutlet(profile([a]), { routes: [rule("r", "*", "a")], agentLayers: [] }, "default", "codex");
  assert.deepEqual([only.current, only.ready, only.allExhausted], [null, 0, true]);
});

test("quota meters are percentages left; credit packages are not windows", () => {
  const meters = quotaMeters({ tiers: [{ name: "five_hour", utilization: 82.4 }, { name: "weekly", utilization: 140 }, { name: "pack", utilization: 10, unit: "credits" }] } as never, "en");
  assert.deepEqual(meters.map(meter => meter.remaining), [18, 0]);
  assert.equal(quotaMeters(undefined, "en").length, 0);
});

test("a fixed-model Share is named only when it differs from the asked model", () => {
  const fixed = share("a", left(50, "up"));
  assert.equal(fixedAnswerModel(fixed, "codex", "gpt"), "up");
  assert.equal(fixedAnswerModel(fixed, "codex", "up "), null);
  assert.equal(fixedAnswerModel(share("b"), "codex", "gpt"), null);
});

test("a tool setup gets a model the rule can answer: the fixed one, or the last one that passed a check", () => {
  const checked = (state: string) => share("c", { appCapabilities: [{ app: "codex", modelHealthStatus: { state, model: "seen", reasonCode: "", recentResults: [] } }] } as never);
  const pick = (...targets: [ReturnType<typeof share>, string?][]) => sampleRouteModel(targets.map(([share, state = "ready"]) => ({ share, state })) as never, "codex");
  assert.equal(pick([share("b")], [share("a", left(50, "up"))]), "up");
  assert.equal(pick([checked("unavailable")], [checked("healthy")]), "seen");
  assert.equal(pick([share("a", left(50, "up")), "unavailable"]), null);
});

test("draft model counts ignore unavailable Shares, include offline ones and break ties in queue order", () => {
  const saved = profile([
    share("a", left(50, " X ")), share("b"), share("c", { ...left(50, "Y"), isOnline: false }),
    share("d", left(50, "X")), share("e", left(50, "Z")), share("f", left(50, "Y")),
    share("other", { ...left(50, "private"), apps: ["claude"] }),
  ]);
  const mix = (model: string, [primary, ...backups]: string[]) => mixedAnswerModels(
    routeTargetViews(saved, rule("r", model, primary, backups)), "codex", model,
  );
  const ids = ["a", "b", "c", "d", "e", "f", "gone", "other"];
  assert.deepEqual(mix("*", ids), { models: [["X", 2], ["Y", 2], [null, 1]], total: 4 });
  assert.deepEqual(mix(" X ", ids), { models: [[null, 3], ["Y", 2], ["Z", 1]], total: 3 });
  assert.deepEqual(mix("*", ["c", "a", "b"]), { models: [["Y", 1], ["X", 1], [null, 1]], total: 3 });
  assert.equal(mix("*", ["a", "d", "gone", "other"]), null);
  assert.equal(mix("X", ["a", "b"]), null);
  assert.equal(mix("*", ["gone"]), null);
});

test("copying rules drops Shares the viewer lost and rules left without any", () => {
  let id = 0;
  const copied = copyRulesForLayer([{ ...rule("1", "*", "gone", ["a", "b"]), strategy: "balanced" }, rule("2", "gpt", "gone")], [share("a"), share("b")], () => `new:${++id}`);
  assert.deepEqual(copied, [{ clientId: "new:1", appType: "codex", requestedModel: "*", targetShareId: "a", candidates: ["b"], strategy: "balanced" }]);
});

test("model suggestions are names clients sent, most used first, never ones already routed", () => {
  const events = [event({ requestedModel: "often" }), event({ requestedModel: "often" }), event({ requestedModel: "once" }), event({ requestedModel: "taken" }),
    event({ requestedModel: "other", appType: "claude" })];
  const draft: RoutingDraft = { routes: [rule("d", "*", "a"), rule("e", "elsewhere", "a")], agentLayers: null };
  assert.deepEqual(requestedModelSuggestions(events, draft, "codex", ["taken"]), ["often", "once", "elsewhere"]);
});

test("switching a tool between default and own rules is one edit", () => {
  const own = [rule("new:1", "*", "a"), rule("new:2", "gpt", "a")];
  const base: RoutingDraft = { routes: [rule("d", "*", "a")], agentLayers: [{ agentKey: "codex", routes: [] }] };
  const switched: RoutingDraft = { ...base, agentLayers: [{ agentKey: "codex", routes: own }] };
  assert.deepEqual(routingEdits(base, switched).map(edit => [edit.kind, edit.layer]), [["own", "codex"]]);
  assert.deepEqual(routingEdits(switched, base).map(edit => edit.kind), ["inherit"]);
  assert.deepEqual(routingEdits(base, { ...base, routes: [rule("d", "*", "b")] }).map(edit => [edit.kind, edit.change?.kind]), [["rule", "targets"]]);
  assert.deepEqual(routingEdits(base, { ...base, routes: [] }).map(edit => edit.kind), ["rule"], "the default layer has nothing to inherit");
});

test("the first blocking rule is found in any layer", () => {
  const at = (routes: DraftModelRoute[]) => firstRoutingProblem({ routes: [rule("d", "*", "a")], agentLayers: [{ agentKey: "codex", routes }] });
  assert.equal(at([rule("o", "gpt", "a")]), null);
  assert.deepEqual(at([rule("o", " ", "a")]), { layer: "codex", app: "codex", clientId: "o", kind: "model" });
  assert.equal(at([rule("o", "gpt-*", "a")])?.kind, "pattern");
  assert.equal(at([rule("o", "gpt", "a"), rule("p", "gpt ", "a")])?.kind, "duplicate");
  assert.equal(at([rule("o", "gpt", "")])?.kind, "target");
  assert.equal(findRuleLayer({ routes: [], agentLayers: [{ agentKey: "pi", routes: [rule("x", "*", "a")] }] }, "x")?.layer, "pi");
  assert.equal(findRuleLayer({ routes: [], agentLayers: null }, "x"), null);
});

test("requests are filed under a tool only when exactly one matched", () => {
  assert.equal(requestTool(event({ agentKey: "codex" })), "codex");
  assert.equal(requestTool(event({ agentKey: "codex", conflict: true })), null);
  assert.equal(requestTool(event({})), null);
  const tried = (statusCode: number) => ({ targetShareId: "a", position: 0, outcome: "response" as const, statusCode, durationMs: 1 });
  assert.equal(requestHadFailure(event({ attempts: [tried(200)] })), false);
  assert.equal(requestHadFailure(event({ attempts: [tried(429), tried(200)] })), true);
  assert.equal(requestHadFailure(event({ phase: "interrupted" })), true);
  assert.equal(requestHadFailure(event({ phase: "streaming", statusCode: 200, attempts: [tried(200)] })), false);
});

test("the failure filter keeps an earlier 504 but ignores a wait or a stop on its own", () => {
  for (const stopped of [false, true]) {
    const row = event({ phase: stopped ? "interrupted" : "routing", answerEnd: stopped ? "client_left" : undefined,
      statusCode: undefined, attempts: [{ targetShareId: "b", position: 1, outcome: stopped ? "response" : "waiting", durationMs: stopped ? 32000 : 0 }] });
    assert.equal(requestHadFailure(row), false);
    row.attempts.unshift({ targetShareId: "a", position: 0, outcome: "response", statusCode: 504, durationMs: 120000 });
    assert.equal(requestHadFailure(row), true);
  }
});

test("failure filters and the warning dot use answerEnd before the transport phase", () => {
  for (const phase of ["complete", "interrupted"] as const) {
    for (const answerEnd of ["upstream_error", "timeout", "connection_lost", "ended_early", "rejected", "too_long"] as const) {
      assert.equal(requestHadFailure(event({ phase, answerEnd })), true);
    }
    assert.equal(requestHadFailure(event({ phase, answerEnd: "client_left" })), false);
    assert.equal(requestHadFailure(event({ phase })), phase === "interrupted");
  }
});

test("the failure filter ignores request-specific switches but keeps final errors and legacy 403s", () => {
  const quota = { targetShareId: "a", position: 0, outcome: "response", statusCode: 403, reason: "quota", durationMs: 1 } as const;
  const ok = { ...quota, targetShareId: "b", position: 1, reason: undefined, statusCode: 200 };
  for (const [statusCode, reason] of [
    [403, "quota"], [403, "tools"], [403, "rejected"], [429, "own_limit"], [409, "own_limit"],
    [400, "history"], [403, "no_model"], [404, "no_model"],
    [400, undefined], [413, undefined], [422, undefined],
  ] as const) {
    const attempt = { ...quota, statusCode, reason };
    assert.equal(requestHadFailure(event({ attempts: [attempt, ok] })), false);
    assert.equal(requestHadFailure(event({ attempts: [attempt], statusCode })), true);
  }
  const busy = { ...quota, reason: "busy", statusCode: 429 } as const;
  assert.equal(requestHadFailure(event({ attempts: [{ ...busy, statusCode: 409 }, ok] })), true);
  assert.equal(requestHadFailure(event({ attempts: [busy, ok] })), true);
  assert.equal(requestHadFailure(event({ attempts: [{ ...busy, outcome: "busy" }, ok] })), false);
  assert.equal(requestHadFailure(event({ attempts: [{ ...busy, outcome: "busy" }], statusCode: 429 })), true);
  assert.equal(requestHadFailure(event({ attempts: [quota, ok], answerEnd: "timeout" })), true);
  assert.equal(requestHadFailure(event({ attempts: [quota, { ...quota, targetShareId: "b" }], statusCode: 403 })), true);
  assert.equal(requestHadFailure(event({ attempts: [{ ...quota, reason: undefined }, ok] })), true);
});

test("unfinished answers change only this rule's first choice and never remove its last available Share", () => {
  const draft = { routes: [rule("r", "*", "a", ["b"])], agentLayers: [] };
  const data = (online: boolean, remainingSecs = 300) => profile([share("a"), share("b", { isOnline: online })], {
    routeCooldowns: [{ routeId: "r", targetShareId: "a", scope: "route", reason: "unfinished", remainingSecs }],
  });
  const current = (online: boolean, seconds?: number) => protocolOutlet(data(online, seconds), draft, "default", "codex").current?.shareId;
  assert.equal(current(true), "b");
  assert.equal(current(false), "a");
  assert.equal(current(true, 0), "a");
  assert.equal(targetCooldown(data(true), "codex", "other", "a"), undefined);
});

test("no response moves the current Share for this rule only and still counts as a failed attempt", () => {
  const draft = { routes: [rule("r", "*", "a", ["b"])], agentLayers: [] };
  const data = (a = share("a"), b = share("b"), remainingSecs = 60) => profile([a, b], {
    routeCooldowns: [{ routeId: "r", targetShareId: "a", scope: "route", reason: "no_response", remainingSecs }],
  });
  const outlet = (p: UserModelRoutingResponse) => protocolOutlet(p, draft, "default", "codex");
  assert.equal(outlet(data()).current?.shareId, "b");
  assert.equal(outlet(data(undefined, undefined, 0)).current?.shareId, "a");
  assert.equal(outlet(data(undefined, share("b", { isOnline: false }))).current?.shareId, "a");
  assert.equal(outlet(data(share("a", { isOnline: false }))).targets[0].state, "offline");
  assert.equal(outlet(data(share("a", { myQuota: { ...daily, exhausted: true } }))).targets[0].state, "exhausted");
  assert.equal(targetCooldown(data(), "codex", "other", "a"), undefined);
  assert.ok(requestHadFailure(event({ attempts: [
    { targetShareId: "a", position: 0, outcome: "response", reason: "no_response", statusCode: 504, durationMs: 120000 },
    { targetShareId: "b", position: 1, outcome: "response", statusCode: 200, durationMs: 800 },
  ] })));
});

test("overload notes use the actual retry count and keep the old explanation for older records", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
    const zh = locale === "zh-CN";
    const attempt = { targetShareId: "a", position: 0, outcome: "response", durationMs: 10, statusCode: 200 } as const;
    assert.equal(attemptReason(attempt, true, undefined, t), null);
    assert.equal(attemptReason({ ...attempt, statusCode: 529 }, false, undefined, t),
      t("gateway.why.next", { reason: t("gateway.why.http.unavailable") }));
    for (const retries of [1, 2]) {
      const count = retries === 1 ? "1 retry" : "2 retries";
      const worked = zh ? `上游过载，重试 ${retries} 次后成功` : `Upstream overloaded, worked after ${count}`;
      const failed = zh ? `上游过载，重试 ${retries} 次仍不行` : `Upstream overloaded, still failing after ${count}`;
      const error = { ...attempt, retries, statusCode: 529 };
      assert.equal(attemptReason({ ...attempt, retries }, true, undefined, t), worked);
      assert.equal(attemptReason(error, true, undefined, t), failed);
      assert.equal(attemptReason(error, false, undefined, t), t("gateway.why.next", { reason: failed }));
      // A retry refused for a known reason says that reason.
      assert.equal(attemptReason({ ...error, statusCode: 403, reason: "quota" }, true, undefined, t), t("gateway.why.quota"));
    }
  }
});

test("copying and inheriting an expiring rule use server ranks within availability groups", () => {
  const saved = { ...rule("r", "*", "a", ["c", "b", "off", "gone"]), strategy: "expiring" as const };
  const ranked = (id: string, rank: number, extra: Partial<UserModelRoutingShare> = {}) => share(id, {
    appCapabilities: [{ app: "codex", expiries: { "*": { rank, known: true } } }], ...extra,
  });
  const data = profile([ranked("a", -1), ranked("b", -2), share("c"), ranked("off", -3, { isOnline: false })]);
  const draft = { routes: [saved], agentLayers: [] };
  const outlet = () => protocolOutlet(data, draft, "codex", "codex");
  assert.equal(outlet().inherited, true);
  assert.deepEqual(outlet().targets.map(target => target.shareId), ["b", "a", "c", "off", "gone"]);
  const [copy] = copyRulesForLayer([saved], data.eligibleShares, () => "copy");
  assert.deepEqual(copy, { ...rule("copy", "*", "a", ["c", "b", "off"]), strategy: "expiring" });
  data.routeCooldowns = [{ routeId: "r", targetShareId: "b", scope: "route", reason: "unfinished", remainingSecs: 60 }];
  assert.equal(outlet().current?.shareId, "a");
  data.eligibleShares[0].maintenance = true;
  assert.equal(outlet().current?.shareId, "c");
  assert.deepEqual(saved.candidates, ["c", "b", "off", "gone"]);
});
