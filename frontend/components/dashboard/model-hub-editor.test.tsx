import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n-all";
import { formatQuotaTime } from "@/lib/share-value-quota";
import { DEFAULT_MODEL_ROUTING_LAYER, type DraftModelRoute } from "@/lib/model-routing";
import { ModelRoutingSession, routingDraftIsDirty } from "@/lib/model-routing-session";
import { gatewayDeepLink, gatewayToolList, protocolOutlet, routeTargetViews, routingEdits, suggestedRouteTargets, visibleLayerProtocols, type RoutingDraft } from "@/lib/model-routing-view";
import type { ModelRouteExpiry, ModelRoutingResolveResponse, UserModelRoutingResponse, UserModelRoutingShare } from "@/lib/types";
import { OutletSentence, ResolveResult, TestAttempts } from "./model-hub-destination";
import { routingEditText } from "./model-hub-save-bar";
import { ModelHubRuleBackup, ModelHubRuleEditor, ModelHubRuleSetup, RULE_SETUP_ID } from "./model-hub-rule-editor";
import { buildShareOptionSearch, ModelHubShareOptions } from "./model-hub-share-options";
import { ModelHubToolList, ModelHubToolOptions, toolSummary } from "./model-hub-tool-list";
import { cooldownText, ShareGatewayCooldown } from "./share-gateway-cooldown";
import { targetReason } from "./model-hub-share-queue";

// Static markup only: no browser, screenshots or UI automation.
function translator(locale: AppLocale) {
  return (key: MessageKey, params?: Record<string, string | number>) =>
    Object.entries(params || {}).reduce((text, [name, value]) => text.replaceAll(`{${name}}`, String(value)), messages[locale][key]);
}
const share = (id: string, extra: Partial<UserModelRoutingShare> = {}): UserModelRoutingShare => ({
  shareId: id, shareName: id, subdomain: `${id}-share`, directApiUrl: "", access: "owner", freeAccess: false, isOnline: true, apps: ["codex"], ...extra,
});
const shares = [
  share("a", { access: "shared", canViewAccountIdentity: false, appCapabilities: [{
    app: "codex", kind: "official_oauth", providerName: "OpenAI", accountEmail: "p***t@example.test",
    modelPolicy: { mode: "single", upstreamModel: "fixed-model" }, quota: { status: "ok", plan: "Plus", tiers: [{ name: "five_hour", utilization: 90 }] },
  }] }),
  share("b"), share("off", { isOnline: false }),
];
const rule: DraftModelRoute = { clientId: "r", appType: "codex", requestedModel: "*", targetShareId: "a", candidates: ["b", "off", "gone"] };
const profile = {
  enabled: true, revision: 1, apiBaseUrl: "https://api.example.test", eligibleShares: shares, agentLayers: [],
  routes: [{ id: "r", appType: "codex", requestedModel: "*", targetShareId: "a", candidates: ["b", "off", "gone"], createdAt: "", updatedAt: "" }],
  routeCooldowns: [{ routeId: "r", targetShareId: "a", remainingSecs: 540, scope: "account" }],
} as unknown as UserModelRoutingResponse;
const never = () => { throw new Error("static render must not mutate"); };

for (const locale of ["en", "zh-CN"] as const) {
  const t = translator(locale);
  for (const exact of [false, true]) test(`${locale}: inherited ${exact ? "warning" : "empty API"} sets only the default rule and can undo`, async () => {
    const codex = { id: "c", appType: "codex" as const, requestedModel: "*", targetShareId: "a", createdAt: "", updatedAt: "" };
    const saved: UserModelRoutingResponse = {
      enabled: true, revision: 1, apiBaseUrl: "", eligibleShares: ["a", "b"].map(id => share(id, { apps: ["claude", "codex"] })),
      routes: exact ? [{ ...codex, id: "m", appType: "claude", requestedModel: "specific" }] : [],
      agentLayers: [{ agentKey: "codex", routes: [codex] }, { agentKey: "claude-code", routes: [] }],
    };
    const session = new ModelRoutingSession({ getRouting: async () => saved, replaceRouting: never });
    session.start();
    await session.load();
    const before = session.getSnapshot();
    const outlet = () => protocolOutlet(saved, session.getSnapshot(), "claude-code", "claude");
    const setup = (suggested = suggestedRouteTargets(saved, "claude")) => ModelHubRuleSetup({
      outlet: outlet(), layer: "claude-code", protocolLabel: "Anthropic", suggested, nameOf: id => `Share-${id}`, disabled: false, t,
      setPassthroughTargets: (appType, shareIds, options) => !!session.command({
        kind: "set_default_targets", appType, shareIds, clientId: "new:default",
      }, options?.layer)?.changed,
    });
    const noShares = renderToStaticMarkup(setup([]));
    assert.ok(noShares.includes(t(exact ? "gateway.rule.missingOthers" : "gateway.rule.noShares", { protocol: "Anthropic" })));
    assert.ok(!noShares.includes("<button"));
    const box = setup()!;
    const html = renderToStaticMarkup(box);
    assert.equal(html.includes('role="note"'), exact);
    assert.ok(html.includes(t("gateway.rule.setDefault")));
    if (!exact) {
      assert.ok(html.includes("Share-a › Share-b") && html.includes(t("gateway.rule.defaultScope")));
    }
    assert.equal(routingDraftIsDirty(session.getSnapshot()), false);
    const button = Children.toArray(box.props.children).find(child =>
      isValidElement<{ id: string }>(child) && child.props.id === RULE_SETUP_ID);
    assert.ok(isValidElement<{ onPress: () => void }>(button));
    button.props.onPress();
    const after = session.getSnapshot();
    assert.deepEqual(after.agentLayers, before.agentLayers);
    assert.deepEqual(after.routes, [...before.routes, { clientId: "new:default", appType: "claude", requestedModel: "*", targetShareId: "a", candidates: ["b"] }]);
    assert.equal(outlet().inherited, true);
    assert.equal(outlet().wildcard?.clientId, "new:default");
    assert.equal(setup(), null);
    assert.equal(routingDraftIsDirty(after), true);
    assert.deepEqual(routingEdits(before, after).map(edit => edit.layer), ["default"]);
    assert.equal(await session.revert(), true);
    assert.deepEqual(session.getSnapshot().routes, before.routes);
    assert.equal(outlet().wildcard, null);
    assert.equal(routingDraftIsDirty(session.getSnapshot()), false);
    session.stop();
  });

  test(`${locale}: a cooling Share is still named in the heading, tool list and preview`, () => {
    const draft = { routes: [{ ...rule, candidates: [] }], agentLayers: [] };
    for (const [scope, reason] of [["route", "failure"], ["account", "unauthorized"]] as const) {
      const routeCooldowns = [{ routeId: "r", targetShareId: "a", remainingSecs: 60, scope, reason }];
      const outlet = protocolOutlet({ ...profile, routeCooldowns }, draft, "default", "codex");
      const text = renderToStaticMarkup(<OutletSentence outlet={outlet} t={t} />).replace(/<[^>]+>/g, "");
      assert.equal(text, t(scope === "route" ? "gateway.now.lastResortRoute" : "gateway.now.lastResortAccount", { name: "a-share" }));
      assert.doesNotMatch(text, /没有可用|No Share/i);
      assert.deepEqual(toolSummary("default", [outlet], t), { tone: "warn", text: locale === "en" ? "Failed recently, still trying" : "最近失败过，仍会试" });
    }
    const due = protocolOutlet({ ...profile, routeCooldowns: [{ routeId: "r", targetShareId: "a", remainingSecs: 0, scope: "account", reason: "rate_limited" }] }, draft, "default", "codex");
    assert.equal(renderToStaticMarkup(<OutletSentence outlet={due} t={t} />).replace(/<[^>]+>/g, ""), locale === "en"
      ? "Nothing else is available. The next request retries a-share." : "没有别的可用，下次请求会重试 a-share。");
    const result: ModelRoutingResolveResponse = {
      appType: "codex", agentKey: null, model: "m", revision: 1, strict: false, matched: true,
      matchedLayer: "default", inherited: false, routeId: "r", ruleModel: "*", matchedWildcard: true, error: null,
      candidates: [{ position: 0, targetShareId: "off", status: "offline" }, { position: 1, targetShareId: "a", status: "last_resort" }],
    };
    const html = renderToStaticMarkup(<ResolveResult result={result} protocol="OpenAI" shareById={id => shares.find(s => s.shareId === id)} locale={locale} t={t} />);
    assert.ok(html.includes(t("gateway.test.goes", { name: "a-share" })));
    assert.match(html, />p\*\*\*t@example\.test</);
    assert.ok(html.includes(locale === "en" ? "Failed recently, still tried when nothing else is available" : "最近失败过，没有别的可用时仍会试"));
  });

  const editor = (route: DraftModelRoute, props: Partial<Parameters<typeof ModelHubRuleEditor>[0]> = {}) => renderToStaticMarkup(
    <ModelHubRuleEditor route={route} fallback={route.requestedModel === "*"} appLabel="OpenAI" targets={routeTargetViews(profile, route)} open onToggle={never}
      onAction={never} onStrategy={never} onModel={never} onRemove={never} locale={locale} t={t} {...props} />);

  for (const inherited of [false, true]) test(`${locale}: a backup click edits only the ${inherited ? "default" : "tool"} draft`, async () => {
    const providerIdentity = { schemaVersion: 1, familyId: "family.openai", category: "openai", displayName: "OpenAI", catalogVersion: "1" };
    const base = { id: "default", appType: "codex" as const, requestedModel: "*", targetShareId: "off", createdAt: "", updatedAt: "" };
    const saved: UserModelRoutingResponse = {
      enabled: true, revision: 7, apiBaseUrl: "", eligibleShares: shares.map(s => ({ ...s, providerIdentity })),
      routes: [base], agentLayers: [{ agentKey: "codex", routes: inherited ? [] : [{ ...base, id: "own" }] }],
    };
    const session = new ModelRoutingSession({ getRouting: async () => saved, replaceRouting: never });
    session.start();
    await session.load();
    const before = session.getSnapshot();
    const focus = gatewayDeepLink("protocol=codex&tool=codex&add=a-share", before, saved)?.focus;
    const outlet = () => protocolOutlet(saved, session.getSnapshot(), "codex", "codex");
    const route = outlet().wildcard!;
    assert.equal(outlet().inherited, inherited);
    assert.deepEqual(focus?.expand, [route.clientId]);
    const props: Parameters<typeof ModelHubRuleBackup>[0] = {
      controller: { ...before, command: (command, options) => session.command(command, options?.layer) },
      route, targets: outlet().targets, layer: "codex", inherited, add: focus?.add, t,
    };
    const note = ModelHubRuleBackup(props)!;
    const render = (open: boolean) => editor(route, { open, readOnly: inherited, targets: props.targets, backup: note });
    const html = render(true).replaceAll("&#x27;", "'");
    assert.ok(html.includes(t("gateway.queue.backup", { name: "a-share" })));
    assert.ok(html.includes(t("gateway.queue.fixedModel", { model: "fixed-model" })));
    assert.ok(html.includes(t(inherited ? "gateway.queue.backupDefault" : "gateway.queue.backupAdd")));
    assert.equal(html.includes(t("gateway.rule.defaultScope")), inherited);
    assert.ok(html.includes(t("gateway.queue.backupOrder")));
    assert.ok(html.includes('role="note"') && html.indexOf('role="note"') < html.indexOf("<ol"));
    assert.ok(!render(false).includes("data-rule-backup"));
    for (const strategy of ["balanced", "expiring"] as const) {
      const other = renderToStaticMarkup(<ModelHubRuleBackup {...props} route={{ ...route, strategy }} />);
      assert.ok(other.includes("a-share") && !other.includes(t("gateway.queue.backupOrder")));
    }
    for (const key of ["busy", "conflict", "loading"] as const) {
      assert.equal(ModelHubRuleBackup({ ...props, controller: { ...props.controller, [key]: true } }), null);
    }
    const refreshed = { ...saved, eligibleShares: saved.eligibleShares.map(s => ({ ...s, isOnline: false })) };
    assert.equal(ModelHubRuleBackup({ ...props, controller: { ...props.controller, profile: refreshed } }), null);
    assert.equal(session.getSnapshot(), before);
    assert.equal(routingDraftIsDirty(before), false);
    const button = Children.toArray(note.props.children).find(child => isValidElement<{ onPress?: unknown }>(child) && child.props.onPress);
    assert.ok(isValidElement<{ onPress: () => void }>(button));
    button.props.onPress();
    const after = session.getSnapshot();
    assert.equal(after.profile?.revision, 7);
    assert.equal(routingDraftIsDirty(after), true);
    assert.deepEqual(routingEdits(before, after).map(edit => edit.layer), [inherited ? "default" : "codex"]);
    assert.equal(outlet().inherited, inherited);
    const updated = outlet().wildcard!;
    assert.deepEqual(updated, { ...route, candidates: ["a"] });
    assert.equal(ModelHubRuleBackup({ ...props, route: updated, targets: outlet().targets }), null);
    assert.match(editor(updated, { readOnly: inherited, targets: outlet().targets }), /data-model-route-row="a" tab[Ii]ndex="-1"/);
    session.stop();
  });

  test(`${locale}: the rule, add list and Share show the same local upstream recovery`, () => {
    const item = { appType: "codex", targetShareId: "a", routeId: "r", scope: "account", reason: "rate_limited", remainingSecs: 240 } as const;
    const now = new Date(2030, 0, 1, 7, 0).getTime();
    const text = (resetsAtMs?: number) => cooldownText({ ...item, resetsAtMs }, t, locale, now);
    const expected = locale === "en" ? "Upstream limit reached, try again in 4 min" : "达到上游限额，4 分钟后再试";
    assert.equal(text(), expected);
    assert.equal(text(now + 60_000), expected);
    assert.equal(text(now - 1000), expected);
    const today = now + 61_000;
    assert.ok(text(today).includes(formatQuotaTime(today, locale, "time")));
    assert.ok(!text(today).includes(formatQuotaTime(today, locale, "date")));
    assert.equal(cooldownText({ ...item, remainingSecs: 0 }, t, locale), t("gateway.limit.rate", { when: t("modelHub.cooldown.probe") }));
    const resetsAtMs = Date.now() + 48 * 3600_000;
    const held = { ...item, resetsAtMs, window: "both" as const };
    const targets = routeTargetViews({ ...profile, routeCooldowns: [held] }, rule);
    const reason = cooldownText(held, t, locale);
    assert.ok(reason.includes(formatQuotaTime(resetsAtMs, locale, "short")));
    assert.equal(targetReason(targets[0], t, locale), reason);
    const add = renderToStaticMarkup(<ModelHubShareOptions options={targets} selected={[]} app="codex" model="*" onAction={never} locale={locale} t={t} />);
    const card = renderToStaticMarkup(<ShareGatewayCooldown items={[held]} locale={locale} t={t} />);
    for (const html of [editor(rule, { targets }), editor(rule, { targets, open: false }), add, card]) {
      assert.ok(html.includes(reason) && html.includes("[overflow-wrap:anywhere]"));
    }
    assert.ok(card.includes("5h + 7d"));
    assert.equal(cooldownText({ ...item, reason: undefined }, t, locale), t("modelHub.cooldown.minutes", { n: 4 }));
  });

  test(`${locale}: a mixed queue summarizes the editable draft above the individual Shares`, () => {
    const fixed = (id: string) => share(id, { appCapabilities: [{ app: "codex", modelPolicy: { mode: "single", upstreamModel: id } }] });
    const draft = { ...rule, candidates: [...(rule.candidates ?? []), "next", "last"] };
    const targets = routeTargetViews({ ...profile, eligibleShares: [...shares, fixed("next"), fixed("last")] }, draft);
    const text = locale === "en"
      ? "These Shares use the requested model (2 Shares), fixed-model (1 Share), next (1 Share) and others (4 models in total). Switching Shares can change which model answers."
      : "这几份 Share 用的模型不同：请求的模型（2 份）、fixed-model（1 份）、next（1 份）等 4 种。换 Share 时，回答的模型也会变。";
    const html = editor(draft, { targets });
    assert.ok(html.includes(text) && html.indexOf(text) < html.indexOf("<ol"));
    const ending = locale === "en" ? "Switching Shares can change which model answers." : "换 Share 时，回答的模型也会变。";
    assert.ok(editor(rule).includes(ending));
    assert.ok(!editor({ ...rule, candidates: [] }).includes(ending));
    assert.ok(!editor({ ...rule, requestedModel: "fixed-model" }).includes(ending));
  });

  test(`${locale}: preview uses the receiving Share's policy and a real test uses the recorded attempts`, () => {
    const shareById = (id: string) => shares.find(s => s.shareId === id);
    const result: ModelRoutingResolveResponse = {
      appType: "codex", agentKey: null, model: "asked", revision: 1, strict: false, matched: true,
      matchedLayer: "default", inherited: false, routeId: "r", ruleModel: "*", matchedWildcard: true, error: null,
      candidates: [{ position: 0, targetShareId: "b", status: "offline" }, { position: 1, targetShareId: "a", status: "eligible" }],
    };
    const preview = (patch: Partial<ModelRoutingResolveResponse>) => renderToStaticMarkup(
      <ResolveResult result={{ ...result, ...patch }} protocol="OpenAI" shareById={shareById} locale={locale} t={t} />);
    const forecast = locale === "en" ? "For asked, this Share answers with fixed-model." : "由 fixed-model 回答，不是 asked";
    assert.ok(preview({}).includes(forecast));
    assert.ok(!preview({ model: "fixed-model" }).includes(t("gateway.test.fixedModel", { requested: "fixed-model", model: "fixed-model" })));
    assert.ok(!preview({ candidates: [{ position: 0, targetShareId: "a", status: "last_resort" },
      { position: 1, targetShareId: "b", status: "eligible" }] }).includes(forecast));
    const html = renderToStaticMarkup(<TestAttempts app="codex" shareById={shareById} locale={locale} t={t} attempts={[
      { position: 0, targetShareId: "a", outcome: "response", statusCode: 502, durationMs: 10, answerModel: "first" },
      { position: 1, targetShareId: "off", outcome: "offline", durationMs: 0, answerModel: "skipped-model" },
      { position: 2, targetShareId: "b", outcome: "response", statusCode: 200, durationMs: 10, answerModel: "second" },
    ]} />);
    const used = (model: string) => t("gateway.why.usedModel", { model });
    assert.ok(html.includes(used("first")) && html.includes(used("second")));
    assert.ok(!html.includes("skipped-model") && !html.includes("fixed-model"));
  });

  test(`${locale}: the queue says which Share is used and why others are passed over`, () => {
    const html = editor(rule);
    assert.match(html, /a-share[\s\S]*b-share[\s\S]*off-share[\s\S]*gone/, "failover order");
    assert.ok(html.includes(t("modelHub.cooldown.minutes", { n: 9 })));
    assert.equal(html.split(t("gateway.queue.current")).length - 1, 1, "one Share in use: the first one ready");
    assert.ok(html.includes(t("gateway.reason.offline")) && html.includes(t("gateway.reason.unavailable")));
    const fixed = t("gateway.queue.fixedModel", { model: "fixed-model" });
    const text = html.replace(/<[^>]+>/g, "").replaceAll("\u00a0", " ");
    assert.ok(text.includes(`p***t@example.test · OpenAI · Plus · ${fixed}`));
    assert.ok(html.includes(t("gateway.queue.left", { percent: 10 })));
    assert.ok(html.includes(`aria-label="${t("gateway.queue.remove", { name: "gone" })}"`), "a missing target stays removable");
    assert.match(html, /title="[^"]*p\*\*\*t@example\.test/, "the tooltip keeps the full masked value");
    assert.equal([...html.matchAll(/data-model-route-target=/g)].length, 4);
    for (const button of html.matchAll(/<button\b[\s\S]*?<\/button>/g)) assert.doesNotMatch(button[0].slice(7), /<button\b/);
  });

  test(`${locale}: the account gets the full line before the fixed-model warning wraps`, () => {
    const account = `${"long".repeat(32)}@example.test`;
    const item = share("a", { appCapabilities: [{ ...shares[0].appCapabilities![0], accountLabel: account }] });
    const html = editor({ ...rule, requestedModel: "other" }, { targets: [{ shareId: "a", share: item, state: "ready" }] });
    assert.ok(html.match(/title="[^"]*"/g)?.some(title => title.includes(account)));
    assert.ok(html.includes(`inline-block max-w-full truncate align-bottom text-slate-700">${account}</span> · </span>`));
    assert.ok(html.includes("OpenAI\u00a0· Plus"));
    assert.ok(html.includes(`text-amber-700">\u00a0· ${t("gateway.queue.fixedModel", { model: "fixed-model" })}</span>`));
    assert.doesNotMatch(html, /p\*\*\*t@example\.test/);
  });

  test(`${locale}: expiry order shows local dates, hides drag controls and keeps removal`, () => {
    const atMs = new Date(2027, 0, 19, 16).getTime();
    const reset = new Date(2027, 0, 7, 16).getTime();
    const item = (id: string, expiry: ModelRouteExpiry) =>
      share(id, { appCapabilities: [{ app: "codex", expiries: { "*": expiry } }] });
    const data = { ...profile, routeCooldowns: [], eligibleShares: [
      item("a", { known: true, atMs, credits: 83, rank: -2 }),
      item("b", { known: true, atMs: reset, percent: 40, rank: -3 }),
      item("full", { known: true, nearFull: true, rank: 1 }),
      item("private", { known: true, rank: -1 }), share("missing"),
    ] };
    const manual = { ...rule, candidates: ["full", "missing", "b", "private"] };
    const route = { ...manual, strategy: "expiring" as const };
    const targets = routeTargetViews(data, route);
    const html = editor(route, { targets });
    for (const strategy of ["priority", "balanced", "expiring"] as const) {
      assert.ok(html.includes(t(`modelHub.strategy.${strategy}`)));
    }
    assert.ok(html.includes(t("gateway.queue.hintExpiring")));
    assert.ok(html.includes(t("gateway.expiry.credits", { amount: 83, date: formatQuotaTime(atMs, locale, "date") })));
    assert.ok(html.includes(t("gateway.expiry.percent", { percent: 40, date: formatQuotaTime(reset, locale, "date") })));
    for (const key of ["nearFull", "unknown", "known"] as const) assert.ok(html.includes(t(`gateway.expiry.${key}`)));
    assert.doesNotMatch(html, /aria-roledescription="sortable"/);
    assert.ok(!html.includes(t("gateway.queue.drag", { name: "a-share" })));
    assert.ok(!html.includes(t("gateway.queue.toTop", { name: "a-share" })));
    assert.equal([...html.matchAll(/data-model-route-target=/g)].length, 5);
    assert.deepEqual(targets.map(target => target.shareId), ["b", "a", "private", "missing", "full"]);
    assert.deepEqual(routeTargetViews(data, manual).map(target => target.shareId), ["a", ...manual.candidates]);
    const [edit] = routingEdits({ routes: [manual], agentLayers: [] }, { routes: [route], agentLayers: [] });
    assert.equal(routingEditText(edit, "OpenAI", id => id, t).text, t("gateway.save.edit.expiring"));
  });

  test(`${locale}: a full balanced queue keeps its handles, ranks and fallback hint`, () => {
    const balanced = { ...rule, strategy: "balanced" as const,
      candidates: ["b", "off", "gone", ...Array.from({ length: 16 }, (_, i) => `extra-${i}`)] };
    const html = editor(balanced);
    assert.equal([...html.matchAll(/data-model-route-target=/g)].length, 20);
    for (const name of ["a-share", "b-share", "extra-15"]) {
      assert.ok(html.includes(`aria-label="${t("gateway.queue.drag", { name })}"`));
    }
    assert.ok(html.includes(t("gateway.queue.toTop", { name: "extra-15" })));
    assert.ok(html.includes(t("gateway.queue.position", { order: 20 })));
    assert.ok(html.includes(t("gateway.queue.hintBalanced")) && html.includes(t("gateway.queue.hintFull", { max: 20 })));
    assert.equal(html.split(t("gateway.queue.current")).length - 1, 1);
    const folded = editor(balanced, { open: false });
    assert.match(folded, /a-share[\s\S]*b-share[\s\S]*off-share/);
    assert.ok(folded.includes(t("gateway.rule.totalShares", { count: 20 })));
    assert.doesNotMatch(folded, /gone|extra-/);
    assert.equal([...editor(balanced, { readOnly: true }).matchAll(/<button\b/g)].length, 1);
  });

  test(`${locale}: a deferred Share explains why another one goes first`, () => {
    const targets = routeTargetViews({ ...profile, routeCooldowns: [
      { routeId: "r", targetShareId: "a", remainingSecs: 299, scope: "route", reason: "unfinished" },
    ] }, rule);
    const html = editor(rule, { targets });
    assert.ok(html.includes(t("gateway.queue.unfinished", { when: t("modelHub.cooldown.minutes", { n: 5 }) })));
    assert.ok(html.includes(t("gateway.queue.current")) && !html.includes(t("modelHub.cooldown.probe")));
  });

  test(`${locale}: missing headers explain the choice under the heading and beside the silent Share`, () => {
    const item = { routeId: "r", targetShareId: "a", appType: "codex", remainingSecs: 299, scope: "route", reason: "no_response" } as const;
    const targets = routeTargetViews({ ...profile, routeCooldowns: [item] }, rule);
    const when = t("modelHub.cooldown.minutes", { n: 5 });
    const full = locale === "en" ? `No response lately, using others first, ${when}` : `最近没有回应，先用别的，${when}`;
    const short = locale === "en" ? `No response lately, ${when}` : `最近没回应，${when}`;
    const html = editor(rule, { targets });
    assert.ok(html.includes(short) && html.includes(full));
    assert.ok(html.slice(html.indexOf("b-share")).includes(t("gateway.queue.current")));
    const collapsed = editor(rule, { targets, open: false });
    assert.ok(collapsed.includes(full) && collapsed.includes("text-amber-700"));
    assert.equal(renderToStaticMarkup(<ShareGatewayCooldown items={[item]} t={t} />), "");
  });

  const daily = { limitUsd: 20, usedPicos: "7700000000000", resetsAtMs: Date.UTC(2030, 0, 2), exhausted: false, subscriptionId: "sub/1" };
  const queue = (items: UserModelRoutingShare[]) => {
    const route = { ...rule, candidates: items.slice(1).map(s => s.shareId) };
    const targets = routeTargetViews({ ...profile, eligibleShares: items, routeCooldowns: [] }, route);
    return editor(route, { targets }).replaceAll("&#x27;", "'");
  };

  test(`${locale}: daily and official meters can appear together, alone or neither`, () => {
    const amount = locale === "en" ? "$12.30 left of $20" : "剩 $12.30 / $20";
    const official = t("gateway.queue.left", { percent: 10 });
    for (const mine of [false, true]) for (const upstream of [false, true]) {
      const html = queue([share("a", { myQuota: mine ? daily : undefined, appCapabilities: upstream ? shares[0].appCapabilities : undefined })]);
      assert.equal(html.includes(t("gateway.quota.today")), mine);
      assert.equal(html.includes(t("gateway.quota.hint")), mine);
      assert.equal(html.includes(amount), mine);
      assert.equal(html.includes(official), upstream);
      assert.equal(html.includes(t("gateway.queue.noQuota")), !mine && !upstream);
      if (mine && upstream) assert.ok(html.indexOf(amount) < html.indexOf(official));
    }
  });

  test(`${locale}: even a lone exhausted Share shows local reset time and a link to its own subscription`, () => {
    const empty = share("a", { myQuota: { ...daily, exhausted: true } });
    const time = formatQuotaTime(daily.resetsAtMs, locale, "short");
    for (const items of [[empty], [empty, shares[1]]]) {
      const html = queue(items);
      assert.ok(html.includes(t("gateway.quota.usedUntil", { time })));
      assert.ok(html.includes(t("gateway.quota.reset", { time })));
      assert.ok(html.includes(t("gateway.quota.left", { amount: "$0", limit: "$20" })));
      assert.ok(html.includes('href="/share-market/?view=mine&amp;daily=sub%2F1"'));
      assert.ok(html.includes(t("gateway.quota.increase")));
      assert.equal(html.includes(t("gateway.queue.current")), items.length > 1);
      if (items.length > 1) assert.ok(html.indexOf("b-share") < html.indexOf(t("gateway.queue.current")));
    }
  });

  test(`${locale}: inherited rules show live state without any way to edit`, () => {
    const html = editor(rule, { readOnly: true });
    assert.ok(html.includes("a-share"));
    assert.doesNotMatch(html, /data-model-route-target|<input/);
    assert.ok(!html.includes(t("modelHub.strategy.balanced")));
    assert.equal([...html.matchAll(/<button\b/g)].length, 1, "only the fold button");
  });

  test(`${locale}: the last Share of "all other models" cannot be removed`, () => {
    const single = { ...rule, candidates: [] };
    assert.doesNotMatch(editor(single), /data-model-route-target/);
    assert.match(editor({ ...single, requestedModel: "gpt" }), /data-model-route-target="a"/);
  });

  test(`${locale}: a model rule keeps its name field, explains problems and offers known names`, () => {
    const html = editor({ ...rule, requestedModel: "" }, { problem: "model", suggestions: ["gpt-seen"] });
    const described = html.match(/<input\b[^>]*aria-invalid="true"[^>]*aria-describedby="([^"]+)"/)?.[1];
    assert.ok(described && html.includes(`id="${described}"`));
    assert.ok(html.includes(t("gateway.save.problem.model")));
    assert.ok(html.includes(">gpt-seen</button>"));
    assert.doesNotMatch(editor({ ...rule, requestedModel: "gpt" }, { suggestions: ["gpt-seen"] }), /gpt-seen/);
    assert.doesNotMatch(editor(rule), /<input/, "the fallback rule has no name to edit");
  });

  test(`${locale}: a folded rule still names its Shares`, () => {
    const html = editor({ ...rule, requestedModel: "gpt" }, { open: false });
    assert.match(html, /aria-expanded="false"[\s\S]*gpt[\s\S]*a-share[\s\S]*b-share/);
    assert.doesNotMatch(html, /<input|<ol/);
  });

  test(`${locale}: the Share checklist locks what cannot change`, () => {
    const render = (selected: string[], props = {}) => renderToStaticMarkup(<ModelHubShareOptions options={routeTargetViews(profile, { ...rule, candidates: ["b", "off"] })}
      selected={selected} app="codex" model="*" onAction={never} locale={locale} t={t} {...props} />);
    const box = (html: string, name: string) => [...html.matchAll(/<button\b[^>]*role="checkbox"[\s\S]*?<\/button>/g)].find(match => match[0].includes(name))![0];
    const last = box(render(["a"], { keepLast: true }), "a-share");
    assert.match(last, /aria-checked="true"/);
    assert.match(last, /disabled=""/);
    assert.match(last, />p\*\*\*t@example\.test</);
    assert.ok(last.includes(t("gateway.queue.keepOne")));
    assert.match(last, /title="[^"]*p\*\*\*t@example\.test/);
    const full = render([...Array.from({ length: 19 }, (_, i) => String(i)), "a"]);
    assert.match(box(full, "b-share"), /disabled=""/, "a full queue takes no more");
    assert.doesNotMatch(box(full, "a-share"), /disabled=""/, "but its Shares can still be unticked");
  });

  test(`${locale}: the checklist searches the displayed account for this protocol only`, () => {
    const user = share("b", { apps: ["codex", "claude"], appCapabilities: [
      { app: "codex", kind: "codex_oauth", accountLabel: "StudioUser", accountEmail: "secondary@example.test" },
      { app: "claude", kind: "claude_oauth", accountLabel: "OtherProtocol" },
    ] });
    const api = share("api", { appCapabilities: [
      { app: "codex", kind: "openai_apikey", apiUrl: "https://api.example.test/v1", providerName: "Custom API", accountLabel: "hidden@example.test" },
    ] });
    const options = routeTargetViews({ ...profile, eligibleShares: [shares[0], user, api] }, { ...rule, candidates: ["b", "api"] });
    const search = buildShareOptionSearch(options, "codex", locale, t);
    const ids = (query: string) => search(query).map(row => row.option.shareId);
    assert.deepEqual(ids("  studiouSER "), ["b"]);
    assert.deepEqual(ids("P***T@"), ["a"]);
    assert.deepEqual(ids("OpenAI"), ["a"]);
    assert.deepEqual(ids("api-share"), ["api"]);
    for (const query of ["secondary@", "OtherProtocol", "hidden@"]) assert.deepEqual(ids(query), []);
    const html = renderToStaticMarkup(<ModelHubShareOptions options={options} selected={[]} app="codex" model="*" onAction={never} locale={locale} t={t} />);
    assert.match(html, />StudioUser</);
    assert.match(html, />Custom API</);
    assert.doesNotMatch(html, /hidden@|secondary@|OtherProtocol/);
  });

  test(`${locale}: the tool picker explains locked rules and shows recent requests for hidden tools`, () => {
    const list = gatewayToolList([], ["default", "grok", "codex"], ["codex"]);
    const requests = { grok: { count: 7, live: false } };
    const html = renderToStaticMarkup(<ModelHubToolOptions options={list.options} requests={requests} onToggle={never} t={t} />);
    const boxes = [...html.matchAll(/<button\b[^>]*role="checkbox"[\s\S]*?<\/button>/g)].map(match => match[0]);
    assert.equal(boxes.length, 2);
    assert.match(boxes[0], /aria-checked="false"[\s\S]*Grok/);
    assert.ok(boxes[0].includes(t("gateway.tools.countTitle", { count: 7, minutes: 15 })));
    assert.match(boxes[1], /aria-checked="true"[^>]*disabled=""[\s\S]*Codex/);
    assert.ok(boxes[1].includes(t("gateway.tools.locked")));
    const nav = (layers: typeof list.order) => renderToStaticMarkup(<ModelHubToolList layers={layers} value="default"
      outlets={() => []} requests={requests} onSelect={never} onReorder={never} t={t} addTool={<button>{t("gateway.tools.add")}</button>} />);
    assert.ok(nav([]).includes(t("gateway.tools.add")));
    const shown = nav(list.order);
    assert.ok(shown.indexOf(t("gateway.tools.default")) < shown.indexOf("Codex"));
    assert.ok(!shown.includes(t("gateway.queue.drag", { name: t("gateway.tools.default") })));
    assert.ok(shown.includes(t("gateway.queue.drag", { name: "Codex" })));
    for (const button of shown.matchAll(/<button\b[\s\S]*?<\/button>/g)) assert.doesNotMatch(button[0].slice(7), /<button\b/);
  });

  test(`${locale}: every tool shows where it goes now and whose rules it uses`, () => {
    const draft: RoutingDraft = { routes: [rule], agentLayers: [{ agentKey: "codex", routes: [{ ...rule, clientId: "own", targetShareId: "b", candidates: [] }] }] };
    const html = renderToStaticMarkup(<ModelHubToolList layers={[DEFAULT_MODEL_ROUTING_LAYER, "codex", "grok"]} value="codex"
      outlets={layer => visibleLayerProtocols(draft, layer).map(app => protocolOutlet(profile, draft, layer, app))}
      requests={{ codex: { count: 3, live: true } }} onSelect={never} t={t} />);
    const row = (name: string) => [...html.matchAll(/<button\b[\s\S]*?<\/button>/g)].map(match => match[0]).find(item => item.includes(`>${name}<`))!;
    assert.match(row("Codex"), /aria-current="true"/);
    assert.ok(row("Codex").includes("b-share") && row("Codex").includes(t("gateway.tools.own")) && row("Codex").includes(t("gateway.tools.count", { count: 3 })));
    assert.ok(row("Grok").includes(t("gateway.tools.inherited")));
    assert.ok(row("Grok").includes("b-share"), "the first choice is cooling down, so the second one is named");
  });
}

test("gateway cooldowns distinguish direct tests, deduplicate rules and isolate protocols", () => {
  const shared = { routeId: "r1", targetShareId: "s", appType: "claude", remainingSecs: 930,
    reason: "rate_limited", window: "7d", scope: "account" } as const;
  for (const locale of ["zh-CN", "en"] as const) {
    const t = translator(locale);
    const html = renderToStaticMarkup(<ShareGatewayCooldown items={[
      shared, { ...shared, routeId: "r2" }, { ...shared, appType: "codex" },
    ]} app="claude" t={t} />);
    assert.equal(html.split("7d").length, 2);
    assert.ok(html.includes(t("gateway.limit.rate", { when: t("gateway.limit.minutes", { n: 16 }) })));
    assert.ok(html.includes(t("gateway.limit.hint")));
    assert.ok(!html.includes("Codex"));
    const halfOpen = renderToStaticMarkup(<ShareGatewayCooldown items={[{ ...shared, remainingSecs: 0 }]} t={t} />);
    assert.ok(halfOpen.includes(t("modelHub.cooldown.probe")));
    assert.ok(!halfOpen.includes(t("gateway.limit.hint")));
    assert.equal(renderToStaticMarkup(<ShareGatewayCooldown t={t} />), "");
  }
});
