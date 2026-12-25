import assert from "node:assert/strict";
import test from "node:test";
import { endMs, endOf, inText, suggested, suggestionText } from "./listing-end";

const now = Date.UTC(2027, 0, 1, 8);
const hour = 3_600_000;
const zh = (text: string) => text;
const base = {
  serverNowMs: now,
  defaultExpiresAt: now + 20 * hour,
  resetMs: now + 20 * hour,
  shareExpiresAt: now + 900 * hour,
};

test("a new listing stays listed and the upstream quota reset is a choice", () => {
  const end = endOf(base);
  assert.equal(end.mode, "never");
  assert.equal(endMs(base, end), undefined);
  assert.equal(endMs(base, { ...end, mode: "auto" }), now + 20 * hour);
  assert.equal(suggestionText(zh, base), "上游额度重置时");
  assert.equal(suggestionText(zh, { ...base, resetMs: null, defaultExpiresAt: now + 24 * hour }), "24 小时后");
  assert.equal(suggestionText(zh, { ...base, defaultExpiresAt: now + 5 * hour }), "上游订阅到期时");
});

test("the Share's own end is not offered as a choice", () => {
  const s = { ...base, defaultExpiresAt: base.shareExpiresAt };
  assert.equal(suggested(s), undefined);
  assert.deepEqual(endOf(s), { mode: "never", at: "" });
  assert.equal(endMs(s, endOf(s)), undefined);
});

test("a saved time is kept to the second and an ended listing starts over", () => {
  const saved = now + 3 * hour + 12_345;
  const s = { ...base, policy: { tokenPeriod: "lifetime" as const, expiresAt: saved } };
  const end = endOf(s);
  assert.equal(end.mode, "at");
  assert.equal(endMs(s, end), saved);
  assert.equal(endMs(s, { mode: "at", at: "2020-01-01T00:00" }), null);
  assert.equal(endMs(s, { mode: "at", at: "" }), null);
  assert.equal(endOf({ ...base, policy: { tokenPeriod: "lifetime" } }).mode, "never");
  assert.equal(endOf({ ...base, policy: { tokenPeriod: "lifetime", expiresAt: now - hour } }).mode, "never");
});

test("the wait is readable", () => {
  assert.deepEqual(
    [0.2, 20, 72].map((h) => inText(zh, h * hour)),
    ["12 分钟后", "约 20 小时后", "约 3 天后"],
  );
});
