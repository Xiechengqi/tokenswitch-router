import assert from "node:assert/strict";
import test from "node:test";
import { applyModelRouteCommand, canonicalModelRoutes, diffModelRoutes, modelRouteTargets, modelRoutesDraftFingerprint, type DraftModelRoute } from "./model-routing";
import type { UserModelRoutingShare } from "./types";
const saved: DraftModelRoute[] = [{ clientId: "r", appType: "codex", requestedModel: "model", targetShareId: "a", candidates: ["b", "c"] }];
const shares: UserModelRoutingShare[] = ["a", "b", "c"].map(shareId => ({ shareId, shareName: shareId, subdomain: shareId, apps: ["codex"], access: "owner", directApiUrl: "", freeAccess: false, isOnline: shareId !== "b" }));
const context = { eligibleShares: shares, savedRoutes: saved, baseRevision: 1 };
test("duplicate append fails atomically and move preserves explicit order", () => {
  const duplicate = applyModelRouteCommand(saved, { kind: "append_targets", clientId: "r", shareIds: ["b"] }, context);
  assert.equal(duplicate.routes, saved);
  assert.equal(duplicate.changed, false);
  const moved = applyModelRouteCommand(saved, { kind: "move_target", clientId: "r", from: 2, to: 0 }, context);
  assert.equal(moved.routes[0].targetShareId, "c");
  assert.deepEqual(moved.routes[0].candidates, ["a", "b"]);
  assert.deepEqual(moved.focus, { clientId: "r", shareId: "c", control: "target" });
});
test("moving a balanced target to the top changes fallback order and keeps the strategy", () => {
  const routes = [{ ...saved[0], strategy: "balanced" as const }];
  const moved = applyModelRouteCommand(routes, { kind: "move_target", clientId: "r", from: 2, to: 0 }, context);
  assert.equal(moved.changed, true);
  assert.deepEqual(moved.routes, [{ ...routes[0], targetShareId: "c", candidates: ["a", "b"] }]);
});

test("restore is fenced by revision and draft fingerprint", () => {
  const draft = saved.map(route => ({ ...route, requestedModel: "changed" }));
  const change = diffModelRoutes(saved, draft)[0];
  const command = { kind: "restore_change" as const, changeId: change.changeId, baseRevision: 1, draftFingerprint: modelRoutesDraftFingerprint(draft) };
  assert.deepEqual(applyModelRouteCommand(draft, command, context).routes, saved);
  assert.equal(applyModelRouteCommand(draft, { ...command, baseRevision: 0 }, context).routes, draft);
});

test("CI registers routing regressions and Rust runtime, metrics and notification coverage", async () => {
  const { readFileSync } = await import("node:fs");
  const packageFile = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  for (const file of ["model-routing-commands.test.ts", "model-routing-test-session.test.ts", "model-routing-session.test.ts"]) {
    assert.ok(packageFile.scripts["test:model-routing"].includes(file), file);
  }
  const shards: Record<string, Record<string, string[]>> = JSON.parse(
    readFileSync(new URL("../../scripts/ci/rust-test-shards.json", import.meta.url), "utf8"),
  );
  const filters = Object.assign({}, ...Object.values(shards));
  for (const filter of ["model_rout", "failover_candidates", "route_breaker", "metrics::tests", "notification_kinds::tests"]) {
    assert.deepEqual(filters[filter], [], filter);
  }
});

test("controller lifetime follows viewer and login context while visibility only suspends reads", async () => {
  const { readFileSync } = await import("node:fs");
  const board = readFileSync(new URL("../components/dashboard/client-board.tsx", import.meta.url), "utf8");
  const panel = readFileSync(new URL("../components/dashboard/model-hub-controller.ts", import.meta.url), "utf8");
  assert.match(board, /hasViewerIdentity \? sessionEmail : ""/);
  assert.match(panel, /const loginContext = useLoginContextKey\(\)/);
  assert.match(panel, /\}\),\s*\[\s*viewerKey\s*,\s*loginContext\s*\]\s*\)/,
    "signing in again must replace the routing session even when the viewer stays the same");
  assert.match(panel, /actorKey:\s*JSON\.stringify\(\[viewerKey,\s*loginContext\]\)/);
  assert.match(panel, /session\.suspend\(\)/);
});

test("model prefixes and temporary duplicate names remain editable; save validates duplicates", async () => {
  const { validateModelRoutes } = await import("./model-routing");
  for (const [existing, desired] of [["gpt-5", "gpt-5-codex"], ["claude-sonnet-4", "claude-sonnet-4-5"]]) {
    let routes = [{ ...saved[0], requestedModel: existing }, { ...saved[0], clientId: "new", requestedModel: "" }];
    for (const character of desired) {
      const value = routes[1].requestedModel + character;
      routes = applyModelRouteCommand(routes, { kind: "set_model", clientId: "new", value }, context).routes;
      assert.equal(routes[1].requestedModel, value);
      if (value === existing) assert.equal(validateModelRoutes(routes), "duplicate");
    }
    assert.equal(routes[1].requestedModel, desired);
    assert.equal(validateModelRoutes(routes), null);
    routes = applyModelRouteCommand(routes, { kind: "set_model", clientId: "new", value: desired + " " }, context).routes;
    assert.equal(routes[1].requestedModel, desired + " ");
  }
});

test("capacity rejects the entire batch and unavailable backups cannot be promoted", () => {
  const many = Array.from({ length: 21 }, (_, index) => ({ ...shares[0], shareId: `s${index}` }));
  const routes = [{ ...saved[0], targetShareId: "s0", candidates: many.slice(1, 19).map(s => s.shareId) }];
  const ctx = { ...context, eligibleShares: many, savedRoutes: routes };
  assert.equal(applyModelRouteCommand(routes, { kind: "append_targets", clientId: "r", shareIds: ["s19", "s20"] }, ctx).routes, routes);
  const unavailable = { ...context, eligibleShares: shares.filter(share => share.shareId !== "b") };
  assert.equal(applyModelRouteCommand(saved, { kind: "move_target", clientId: "r", from: 1, to: 0 }, unavailable).routes, saved);
});

test("an unavailable saved primary may move down the queue but never back up", async () => {
  const { hasNewUnavailableRouteTarget } = await import("./model-routing");
  const revoked = { ...context, eligibleShares: shares.filter(share => share.shareId !== "a") };
  const demoted = applyModelRouteCommand(saved, { kind: "move_target", clientId: "r", from: 0, to: 2 }, revoked);
  assert.equal(demoted.changed, true);
  assert.equal(demoted.error, undefined);
  assert.equal(demoted.routes[0].targetShareId, "b");
  assert.deepEqual(demoted.routes[0].candidates, ["c", "a"]);
  const profile = { enabled: true, revision: 1, apiBaseUrl: "", eligibleShares: revoked.eligibleShares,
    routes: [{ id: "r", appType: "codex" as const, requestedModel: "model", targetShareId: "a", candidates: ["b", "c"], createdAt: "", updatedAt: "" }] };
  assert.equal(hasNewUnavailableRouteTarget(demoted.routes, profile), false, "save pre-check agrees with the command");
  const promoted = applyModelRouteCommand(demoted.routes, { kind: "move_target", clientId: "r", from: 2, to: 0 }, revoked);
  assert.equal(promoted.error?.code, "target_unavailable");
});

test("clearing defaults removes the rule; clearing exact targets retains an invalid draft", () => {
  assert.equal(applyModelRouteCommand(saved, { kind: "remove_targets", clientId: "r", shareIds: ["a", "b", "c"] }, context).routes.length, 1);
  const defaults = [{ ...saved[0], requestedModel: "*" }];
  assert.equal(applyModelRouteCommand(defaults, { kind: "remove_targets", clientId: "r", shareIds: ["a", "b", "c"] }, { ...context, savedRoutes: defaults }).routes.length, 0);
});

test("Unicode limits count code points", async () => {
  const { validateModelRoutes } = await import("./model-routing");
  assert.equal(validateModelRoutes([{ ...saved[0], requestedModel: "😀".repeat(200) }]), null);
  assert.ok(validateModelRoutes([{ ...saved[0], requestedModel: "😀".repeat(201) }]));
});

test("model editing remains possible when a saved target loses eligibility", () => {
  const result = applyModelRouteCommand(saved, { kind: "set_model", clientId: "r", value: "new-name " }, { ...context, eligibleShares: [] });
  assert.equal(result.routes[0].requestedModel, "new-name ");
  assert.equal(result.error, undefined);
});

test("removing and restoring rules provide a stable focus destination", () => {
  const routes = [...saved, { ...saved[0], clientId: "next", requestedModel: "next-model" }];
  const ctx = { ...context, savedRoutes: routes };
  const removed = applyModelRouteCommand(routes, { kind: "remove_rule", clientId: "r" }, ctx);
  assert.deepEqual(removed.focus, { clientId: "next", control: "model" });
  const change = diffModelRoutes(routes, removed.routes)[0];
  const restored = applyModelRouteCommand(removed.routes, { kind: "restore_change", changeId: change.changeId, baseRevision: 1,
    draftFingerprint: modelRoutesDraftFingerprint(removed.routes) }, ctx);
  assert.deepEqual(restored.routes, routes);
  assert.equal(restored.focus?.clientId, "r");
  assert.equal(restored.focus?.control, "model");
  const last = applyModelRouteCommand(saved, { kind: "remove_rule", clientId: "r" }, context);
  assert.equal(last.focus?.control, "add");
});

test("queue edits run as draft commands and focus targets have DOM anchors", async () => {
  const { readFileSync } = await import("node:fs");
  const read = (file: string) => readFileSync(new URL(`../components/dashboard/${file}`, import.meta.url), "utf8");
  const queue = read("model-hub-share-queue.tsx"), options = read("model-hub-share-options.tsx"), panel = read("model-hub-panel.tsx");
  assert.match(queue, /onAction\?\.\(\{ kind: "move_target", from, to \}\)/);
  assert.match(queue, /onAction\?\.\(\{ kind: "remove_targets", shareIds: \[targets\[index\]\.shareId\] \}\)/);
  assert.match(options, /kind: on \? "remove_targets" : "append_targets"/);
  // The queue keeps focus on its own rows, and edits go to the layer on screen.
  assert.match(panel, /controller\.command\(\{ \.\.\.action, clientId: rule\.clientId \}, \{ focus: false, \.\.\.editLayer \}\)/);
  assert.match(panel, /const editLayer = layered \? \{ layer \} : \{\};/);
  assert.match(queue, /data-model-route-target=\{target\.shareId\}/);
  assert.match(read("model-hub-controller.ts"), /node\.dataset\.modelRouteTarget === focus\.shareId/);
});

test("replacing a protocol is one step that leaves the other protocols alone", () => {
  const both = shares.map(share => ({ ...share, apps: ["codex", "claude"] as UserModelRoutingShare["apps"] }));
  const claude: DraftModelRoute = { clientId: "c", appType: "claude", requestedModel: "*", targetShareId: "a", candidates: [] };
  const ctx = { ...context, eligibleShares: both };
  const own: DraftModelRoute[] = [{ clientId: "new:1", appType: "codex", requestedModel: "*", targetShareId: "b", candidates: ["a"] }];
  const replaced = applyModelRouteCommand([...saved, claude], { kind: "replace_protocol", appType: "codex", routes: own }, ctx);
  assert.equal(replaced.changed, true);
  assert.deepEqual(replaced.routes, [claude, ...own]);
  assert.deepEqual(applyModelRouteCommand([...saved, claude], { kind: "replace_protocol", appType: "codex", routes: [] }, ctx).routes, [claude]);
  assert.equal(applyModelRouteCommand(own, { kind: "replace_protocol", appType: "codex", routes: own }, ctx).changed, false);
});

test("replacing a protocol refuses foreign, duplicate and newly unavailable rules", () => {
  const run = (routes: DraftModelRoute[], eligible = shares) =>
    applyModelRouteCommand([], { kind: "replace_protocol", appType: "codex", routes }, { ...context, eligibleShares: eligible });
  assert.equal(run([{ ...saved[0], appType: "claude" }]).error?.code, "unsupported_protocol");
  assert.equal(run([saved[0], { ...saved[0], clientId: "r2" }]).error?.code, "duplicate_model");
  assert.equal(run([{ ...saved[0], clientId: "new:1" }], shares.slice(1)).error?.code, "target_unavailable");
  assert.equal(run(saved, shares.slice(1)).changed, true, "a saved rule comes back even when one of its Shares is gone");
});

test("strategy is its own restorable change and is dropped with a single target", () => {
  const balanced = applyModelRouteCommand(saved, { kind: "set_strategy", clientId: "r", strategy: "balanced" }, context);
  assert.equal(balanced.changed, true);
  assert.equal(balanced.routes[0].strategy, "balanced");
  const change = diffModelRoutes(saved, balanced.routes);
  assert.deepEqual(change.map(item => item.kind), ["strategy"]);
  const restored = applyModelRouteCommand(balanced.routes, { kind: "restore_change", changeId: change[0].changeId, baseRevision: 1,
    draftFingerprint: modelRoutesDraftFingerprint(balanced.routes) }, context);
  assert.equal(restored.routes[0].strategy, undefined);
  const single = applyModelRouteCommand(balanced.routes, { kind: "set_targets", clientId: "r", shareIds: ["a"] }, context);
  assert.equal(single.routes[0].strategy, undefined);
  const refused = applyModelRouteCommand(single.routes, { kind: "set_strategy", clientId: "r", strategy: "balanced" }, context);
  assert.equal(refused.changed, false);
});

test("switching all three strategies preserves the manual order and can restore expiring", () => {
  const change = (routes: DraftModelRoute[], strategy: "priority" | "balanced" | "expiring") =>
    applyModelRouteCommand(routes, { kind: "set_strategy", clientId: "r", strategy }, context).routes;
  const balanced = change(saved, "balanced");
  const expiring = change(balanced, "expiring");
  assert.equal(canonicalModelRoutes(expiring)[0].strategy, "expiring");
  assert.deepEqual(diffModelRoutes(balanced, expiring).map(item => item.kind), ["strategy"]);
  assert.notEqual(modelRoutesDraftFingerprint(balanced), modelRoutesDraftFingerprint(expiring));
  const manual = change(expiring, "priority");
  assert.deepEqual(modelRouteTargets(manual[0]), ["a", "b", "c"]);
  assert.deepEqual(canonicalModelRoutes(manual), canonicalModelRoutes(saved));
  const [edit] = diffModelRoutes(expiring, manual);
  const undo = applyModelRouteCommand(manual, { kind: "restore_change", changeId: edit.changeId, baseRevision: 1,
    draftFingerprint: modelRoutesDraftFingerprint(manual) }, { ...context, savedRoutes: expiring });
  assert.deepEqual(undo.routes, expiring);
});
