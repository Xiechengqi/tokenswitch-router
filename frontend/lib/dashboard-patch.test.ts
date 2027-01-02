import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { applyDashboardPatch } from "./dashboard-patch";
import type { DashboardResponse } from "./types";

const fixture = JSON.parse(readFileSync(new URL("../../tests/fixtures/dashboard-patch-v1.json", import.meta.url), "utf8"));
const { patch } = fixture;
const old: DashboardResponse = fixture.old;
const tag = `"${patch.base}"`;

test("dashboard patch matches the Router fixture, reusing unchanged objects without modifying the base", () => {
  const before = structuredClone(old);
  for (const etag of [tag, `W/${tag}`, `"${patch.base}-gzip"`, `W/"${patch.base}-gzip"`]) {
    const next = applyDashboardPatch(old, etag, patch);
    assert.deepEqual(next, fixture.new);
    assert.notEqual(next, old);
    assert.equal(next.map, old.map);
    assert.equal(next.clients[0], old.clients[1]);
    assert.equal(next.clients[1].installation, old.clients[0].installation);
    assert.equal(next.shares![0], old.shares![1]);
    assert.notEqual(next.shares![1], old.shares![0]);
    assert.equal(next.shares![1].healthTimeline, old.shares![0].healthTimeline);
    assert.equal(next.shares![2], patch.lists.shares[2]);
    assert.equal("ownerEmail" in next.shares![2], false);
    assert.equal("pendingClients" in next, false);
    assert.deepEqual(old, before);
  }
});

test("a dashboard patch can empty one list and leave the others intact", () => {
  const next = applyDashboardPatch(old, tag, { ...patch, set: {}, unset: [], lists: { clients: [] } });
  assert.deepEqual(next.clients, []);
  assert.equal(next.shares, old.shares);
  assert.equal(next.stats, old.stats);
  assert.equal(next.generatedAt, patch.generatedAt);
});

test("dashboard rejects a wrong base, malformed envelope, invalid list or bad reference", () => {
  assert.throws(() => applyDashboardPatch(old, '"other"', patch));
  for (const bad of [
    null, [], {}, { ...patch, generatedAt: null }, { ...patch, set: [] }, { ...patch, unset: [5] },
    { ...patch, unset: ["stats"] }, { ...patch, lists: null }, { ...patch, lists: { stats: [] } },
    { ...patch, lists: { shares: {} } }, { ...patch, set: { shares: [] } },
  ]) assert.throws(() => applyDashboardPatch(old, tag, bad));
  for (const item of [-1, 0.5, old.clients.length, "0", null, [], [0], [0, null], [1, []], [0, {}, {}], [2, {}]]) {
    assert.throws(() => applyDashboardPatch(old, tag, { ...patch, lists: { clients: [item] } }));
  }
});
