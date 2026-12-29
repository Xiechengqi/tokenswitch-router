import assert from "node:assert/strict";
import test from "node:test";
import { callLine, failureCause, failureHint, firstUse, ownTest, type Call } from "./connection";
import type { Words } from "./model";

const zh: Words = (text) => text;
const en: Words = (_, text) => text;
const call: Call = { atMs: 12_500, status: 200, ok: true, tool: "codex", model: "gpt-6.1-terra" };

test("the live line waits, offers help at 90 seconds, and reports the actual tool and outcome", () => {
  assert.match(callLine(undefined, 1000, 90_999, zh), /等待你的工具/);
  assert.match(callLine(undefined, 1000, 91_000, zh), /新开终端.*每一步.*别的账号/);
  assert.equal(callLine(call, 0, 13_000, zh), "已收到 Codex 的请求 · gpt-6.1-terra · 刚刚");
  assert.match(callLine({ ...call, tool: null }, 0, 13_000, en), /^Received a request · gpt-6.1-terra · just now$/);
  assert.match(callLine({ ...call, tool: "gemini" }, 0, 13_000, en), /Gemini CLI/);
  assert.match(callLine({ ...call, tool: "claude", ok: false, status: 401 }, 0, 13_000, zh), /Claude Code.*失败.*HTTP 401.*API Key/);
});

test("an in-flight or delayed test never turns the line green, even with second-only timestamps", () => {
  const tests = [{ from: 12_340, until: 12_800 }, { from: 20_000, until: Infinity }];
  const anonymous = { ...call, tool: null };
  assert.equal(ownTest(anonymous, tests), true);
  assert.equal(ownTest({ ...anonymous, atMs: 12_000, ok: false }, tests), true);
  assert.equal(ownTest({ ...anonymous, atMs: 21_000 }, tests), true);
  assert.equal(ownTest(call, tests), false);
  assert.equal(ownTest({ ...anonymous, atMs: 14_000 }, tests), false);
});

test("failures give a next step in both languages without exposing the upstream body", () => {
  for (const [status, reason, cause] of [
    [503, "share_offline", "offline"], [503, "share-tunnel-connection-lost", "offline"], [503, "tunnel-reconnecting", "offline"],
    [404, "share-offline", "offline"], [429, "value_quota_exhausted", "quota"],
    [403, "", "auth"], [429, "tokenswitch_rate_limited", "busy"], [429, "value_quota_busy", "busy"],
    [0, "operation timed out", "timeout"], [502, "bad gateway", "upstream"],
  ] as const) {
    const kind = failureCause(status, JSON.stringify({ reason, private: "secret" }));
    assert.equal(kind, cause);
    for (const w of [zh, en]) assert.doesNotMatch(failureHint(kind, w), /secret|[{}]/);
  }
});

test("a delayed JSON error still identifies a Share timeout after HTTP 200", () => {
  assert.equal(failureCause(200, '{"error":{"code":"share_response_timeout","message":"这次可能已经产生用量。"}}'), "timeout");
});

test("only an active and available subscription known to be unused gets a notice", () => {
  const unused = { status: "active", everUsed: false, outage: false } as const;
  assert.equal(firstUse(unused), true);
  for (const status of ["pending", "renewing", "closing", "ended"] as const)
    assert.equal(firstUse({ ...unused, status }), false);
  assert.equal(firstUse({ ...unused, outage: true }), false);
  assert.equal(firstUse({ ...unused, everUsed: true }), false);
  assert.equal(firstUse({ ...unused, everUsed: undefined }), false);
});

test("an upstream refusal points to the seller in My subscriptions", () => {
  assert.match(failureHint("upstream", zh), /我的订阅』里联系卖家/);
  assert.match(failureHint("upstream", en), /contact the seller in My subscriptions/);
});
