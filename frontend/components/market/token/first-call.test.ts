import assert from "node:assert/strict";
import test from "node:test";
import type { KeyInfo } from "./common";
import { firstCall } from "./first-call";

const key = (over: Partial<KeyInfo> = {}) => ({ id: "k", state: "active", lastUsedMs: null, ...over }) as KeyInfo;

test("the guide follows what the buyer already has", () => {
  assert.deepEqual(firstCall([], true), { done: [], current: "key", key: undefined });
  // Money first is fine: that step is ticked and the key is still next.
  assert.deepEqual(firstCall([], false), { done: ["funds"], current: "key", key: undefined });
  assert.equal(firstCall([key()], true)?.current, "funds");
  const managed = key({ subscriptionId: "sub", lastUsedMs: 1 });
  assert.equal(firstCall([managed], false)?.current, "key");
  assert.equal(firstCall([managed, key({ id: "own" })], false)?.key?.id, "own");
  const ready = firstCall([key()], false);
  assert.deepEqual([ready?.done, ready?.current, ready?.key?.id], [["key", "funds"], "connect", "k"]);
});

test("a key that cannot be used does not count, and one that was used ends the guide", () => {
  assert.equal(firstCall([key({ state: "expired" })], false)?.current, "key");
  assert.equal(firstCall([key({ state: "paused", lastUsedMs: 5 }), key()], true), null);
});

test("an available free trial puts connection before funding without marking the wallet funded", () => {
  const k = key();
  assert.deepEqual(firstCall([k], true, true), { done: ["key"], current: "connect", key: k });
  assert.equal(firstCall([], true, true)?.current, "key");
  assert.equal(firstCall([k], true, false)?.current, "funds");
  assert.equal(firstCall([key({ lastUsedMs: 1 })], true, true), null);
});
