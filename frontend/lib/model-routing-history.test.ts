import "./heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { routingEditText } from "@/components/dashboard/model-hub-save-bar";
import { interpolate, messages, type MessageKey, type MessageValues } from "./i18n-all";
import { canonicalModelRoutes, draftAgentLayers, hasNewUnavailableRouteTarget, modelRouteTargets, type DraftModelRoute } from "./model-routing";
import { ModelRoutingSession, routingDrafts, routingDraftIsDirty } from "./model-routing-session";
import { restoreRoutingVersion, routingEdits, routingHistoryDraft, routingHistoryRows, type RoutingDraft } from "./model-routing-view";
import type { ModelRoutingApp, ModelRoutingVersion, ReplaceUserModelRoutingRequest, UserModelRouteInput, UserModelRoutingResponse, UserModelRoutingShare } from "./types";

const rule = (targetShareId: string, candidates: string[] = [], requestedModel = "*", appType: ModelRoutingApp = "codex"): UserModelRouteInput =>
  ({ appType, requestedModel, targetShareId, candidates });
const live = (clientId: string, input: UserModelRouteInput): DraftModelRoute => ({ ...input, clientId });
const shares: UserModelRoutingShare[] = ["a", "b", "c"].map(shareId => ({
  shareId, shareName: shareId, subdomain: shareId, directApiUrl: "", access: "owner", freeAccess: false,
  isOnline: false, apps: shareId === "c" ? ["claude"] : ["codex", "claude"],
}));
const saved: RoutingDraft = {
  routes: [live("default", rule("a"))],
  agentLayers: [
    { agentKey: "claude-code", routes: [live("claude", rule("a", [], "*", "claude"))] },
    { agentKey: "codex", routes: [live("codex", rule("a"))] },
  ],
};
const version = (revision: number, id: string, claude?: string): ModelRoutingVersion => ({
  revision, createdAt: "", routes: [rule(id)],
  agentLayers: claude ? [
    { agentKey: "claude-code", routes: [{ ...rule(claude, ["a", "c"], "*", "claude"), strategy: "balanced" }] },
    { agentKey: "codex", routes: [rule(id)] },
  ] : [],
});

test("one tool, default and all tools restore by layer, API and exact model, keeping existing client IDs", () => {
  const earlier = routingHistoryDraft(version(1, "b", "b"));
  const original = structuredClone(saved);
  const one = restoreRoutingVersion(saved, shares, earlier, "claude-code");
  assert.ok(one.changed);
  assert.deepEqual(one.draft.routes, saved.routes);
  assert.deepEqual(one.draft.agentLayers![1], saved.agentLayers![1]);
  assert.deepEqual(one.draft.agentLayers![0].routes, [{ ...live("claude", rule("b", ["a", "c"], "*", "claude")), strategy: "balanced" }]);
  assert.deepEqual(routingEdits(saved, one.draft).map(edit => edit.change?.kind), ["targets", "strategy"]);
  const defaults = restoreRoutingVersion(saved, shares, earlier, "default");
  assert.deepEqual(defaults.draft.agentLayers, saved.agentLayers);
  const all = restoreRoutingVersion(saved, shares, earlier, "all");
  assert.deepEqual(all.draft.routes, [live("default", rule("b"))]);
  assert.deepEqual(all.draft.agentLayers![0], one.draft.agentLayers![0]);
  assert.deepEqual(all.draft.agentLayers![1].routes, [live("codex", rule("b"))]);
  assert.equal(restoreRoutingVersion(all.draft, shares, earlier, "all").changed, false);
  assert.deepEqual(saved, original);
});

test("restoring between priority and expiring preserves the saved ID, snapshot order and edit text", () => {
  const priority = rule("b", ["c", "a"], "*", "claude");
  const expiring: UserModelRouteInput = { ...rule("c", ["b", "a"], "*", "claude"), strategy: "expiring" };
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages["zh-CN"][key], values);
  for (const [from, to, text] of [
    [priority, expiring, ["队列改为 先用快到期的（c · b · a）", "改为先用快到期的"]],
    [expiring, priority, ["队列改为 b › c › a", "改为按顺序"]],
  ] as const) {
    const current = { routes: [live("r", from)], agentLayers: null };
    const earlier = routingHistoryDraft({ routes: [to], agentLayers: [] });
    const { draft } = restoreRoutingVersion(current, shares, earlier, "default");
    assert.deepEqual(draft.routes, [live("r", to)]);
    assert.deepEqual(canonicalModelRoutes(draft.routes), [to]);
    const edits = routingEdits(current, draft);
    assert.deepEqual(edits.map(edit => edit.change?.kind), ["targets", "strategy"]);
    assert.deepEqual(edits.map(edit => routingEditText(edit, "Anthropic", id => id, t).text), text);
  }
});

test("only expiring survives a single Share, whether saved alone or left after filtering", () => {
  for (const input of [rule("b"), rule("gone", ["b"])]) {
    for (const strategy of ["expiring", "balanced"] as const) {
      const earlier = routingHistoryDraft({ routes: [{ ...input, strategy }], agentLayers: [] });
      const result = restoreRoutingVersion(saved, shares, earlier, "default");
      assert.equal(result.droppedShares, input.targetShareId === "gone" ? 1 : 0);
      const expected = strategy === "expiring" ? { ...rule("b"), strategy } : rule("b");
      assert.deepEqual(result.draft.routes, [live("default", expected)]);
    }
  }
});

test("keeps queue order, promotes the next eligible Share and leaves a fully lost rule alone", () => {
  const current = { routes: [live("r", rule("b")), live("kept", rule("b", [], "M"))], agentLayers: null };
  const earlier = routingHistoryDraft({ routes: [
    rule("deleted", ["c", "a", "revoked", "b"]), rule("deleted", [], "M"), rule("revoked", [], "m"),
  ], agentLayers: [] });
  const result = restoreRoutingVersion(current, shares, earlier, "default");
  assert.equal(result.droppedShares, 3);
  assert.equal(result.skippedRules, 2);
  assert.deepEqual(result.draft.routes, [live("r", rule("a", ["b"])), current.routes[1]]);
  assert.equal(result.draft.agentLayers, null);
  const lost = restoreRoutingVersion(current, shares, { routes: [live("x", rule("gone"))], agentLayers: null }, "all");
  assert.ok(lost.allUnavailable);
  assert.equal(lost.changed, false);
  assert.deepEqual(lost.draft, current);
});

test("only the same saved rule can retain inaccessible Shares, never promote a stale backup", () => {
  const original = rule("old", ["backup"]);
  const current = { routes: [live("r", original)], agentLayers: null };
  const profile: UserModelRoutingResponse = { enabled: true, revision: 7, apiBaseUrl: "", eligibleShares: shares,
    routes: [{ ...original, id: "r", createdAt: "", updatedAt: "" }] };
  for (const [queue, expected] of [
    [["old", "a", "backup"], ["old", "a", "backup"]],
    [["gone", "backup", "a", "old"], ["a", "old"]],
    [["a", "backup", "old"], ["a", "backup", "old"]],
  ]) {
    const earlier = routingHistoryDraft({ routes: [rule(queue[0], queue.slice(1)), rule("old", ["b"], "M")], agentLayers: [] });
    const { draft } = restoreRoutingVersion(current, shares, earlier, "default");
    assert.deepEqual(modelRouteTargets(draft.routes[0]), expected);
    assert.deepEqual(modelRouteTargets(draft.routes[1]), ["b"]);
    assert.equal(hasNewUnavailableRouteTarget(draft.routes, profile), false);
  }
});

test("empty layers round trip between own rules and inheritance, unknown strategies follow priority", () => {
  const legacy = routingHistoryDraft(version(1, "a"));
  const inherit = restoreRoutingVersion(saved, shares, legacy, "claude-code").draft;
  assert.deepEqual(routingEdits(saved, inherit).map(edit => edit.kind), ["inherit"]);
  const raw = version(2, "a", "b");
  for (const input of [raw.routes[0], raw.agentLayers[0].routes[0]]) Object.assign(input, { strategy: "future" });
  const own = restoreRoutingVersion(inherit, shares, routingHistoryDraft(raw), "claude-code").draft;
  assert.deepEqual(routingEdits(inherit, own).map(edit => edit.kind), ["own"]);
  assert.equal(own.agentLayers![0].routes[0].strategy, undefined);
  assert.equal(routingHistoryDraft(raw).routes[0].strategy, undefined);
  assert.equal(restoreRoutingVersion(saved, shares, routingHistoryDraft({ routes: [], agentLayers: [] }), "all").draft.routes.length, 0);
});

test("history compares adjacent saves, filters before picking Current, and waits at the page boundary", () => {
  const versions = [version(3, "a", "b"), version(2, "b", "b"), version(1, "a")];
  const partial = routingHistoryRows({ versions: versions.slice(0, 2), next: 2 }, "claude-code");
  assert.deepEqual(partial, []);
  const rows = routingHistoryRows({ versions, next: null }, "claude-code");
  assert.deepEqual(rows.map(r => [r.revision, r.current]), [[2, true]]);
  assert.deepEqual(rows[0].target, routingHistoryDraft(versions[2]));
  const all = routingHistoryRows({ versions, next: null }, "all");
  assert.deepEqual(all.map(r => r.revision), [3, 2, 1]);
  assert.deepEqual(all[0].target, routingHistoryDraft(versions[1]));
  assert.deepEqual(all[2].target, routingHistoryDraft(versions[2]));
  assert.deepEqual(routingHistoryRows({ versions: versions.slice(2), next: null }, "all")[0].target, { routes: [], agentLayers: [] });
  const oldest = routingHistoryRows({ versions: versions.slice(0, 2), next: null }, "all").at(-1)!;
  assert.equal(oldest.edits.length, 0);
  assert.deepEqual(oldest.target, routingHistoryDraft(versions[1]));
});

test("restore publishes one whole draft, ignores stale and dirty attempts and only Save sends expectedRevision", async () => {
  const profile: UserModelRoutingResponse = { enabled: true, revision: 9, apiBaseUrl: "", eligibleShares: shares,
    routes: [{ ...rule("a"), id: "real", createdAt: "", updatedAt: "" }], agentLayers: [] };
  const writes: ReplaceUserModelRoutingRequest[] = [];
  const session = new ModelRoutingSession({ getRouting: async () => profile, replaceRouting: async input => {
    writes.push(input);
    throw Object.assign(new Error("conflict"), { status: 409, code: "model_routing_revision_conflict" });
  } });
  session.start();
  await session.load();
  const before = session.getSnapshot();
  const { draft } = restoreRoutingVersion(before, shares, routingHistoryDraft(version(4, "b", "b")), "all");
  const publications: RoutingDraft[] = [];
  session.subscribe(() => publications.push(session.getSnapshot()));
  assert.equal(session.restoreDraft({ ...profile }, draft), false);
  assert.ok(session.restoreDraft(profile, draft));
  assert.equal(session.restoreDraft(profile, before), false);
  assert.equal(publications.length, 1);
  assert.deepEqual(publications[0].routes, draft.routes);
  assert.deepEqual(publications[0].agentLayers, draft.agentLayers);
  assert.ok(routingDraftIsDirty(session.getSnapshot()));
  assert.equal(writes.length, 0);
  assert.equal(await session.save(), false);
  assert.equal(writes.length, 1);
  assert.equal(writes[0].expectedRevision, 9);
  assert.deepEqual(writes[0].routes, [rule("b")]);
  assert.deepEqual(writes[0].agentLayers?.find(l => l.agentKey === "claude-code")?.routes, version(4, "b", "b").agentLayers[0].routes);
  assert.ok(session.getSnapshot().conflict);
  assert.deepEqual(session.getSnapshot().routes, draft.routes);
});

test("one layer cannot push a 500-rule profile over the total limit, even temporarily", async () => {
  const profile: UserModelRoutingResponse = { enabled: true, revision: 5, apiBaseUrl: "", eligibleShares: shares, routes: [],
    agentLayers: (["claude-code", "codex", "grok", "agy", "opencode"] as const).map(agentKey => ({
      agentKey, routes: Array.from({ length: 100 }, (_, i) =>
        ({ ...rule("a", [], String(i)), id: `${agentKey}-${i}`, createdAt: "", updatedAt: "" })),
    })) };
  const session = new ModelRoutingSession({ getRouting: async () => profile, replaceRouting: async () => assert.fail("no PUT") });
  session.start();
  await session.load();
  const before = { routes: routingDrafts(profile), agentLayers: draftAgentLayers(profile) };
  const result = restoreRoutingVersion(before, shares, routingHistoryDraft(version(1, "a")), "default");
  assert.ok(result.tooMany);
  assert.equal(session.restoreDraft(profile, result.draft), false);
  assert.equal(session.getSnapshot().commandError, "too_many_total_routes");
  assert.deepEqual(session.getSnapshot().routes, before.routes);
  assert.deepEqual(session.getSnapshot().agentLayers, before.agentLayers);
});
