import assert from "node:assert/strict";
import test from "node:test";
import { familyKeyName, WHOLE, type SellerRecord, type Words } from "./model";
import { shareAlertCriteria, shareAlertText, shopReminder } from "./shop-summary";

const zh: Words = (text) => text;
const en: Words = (_, text) => text;
const sellerRecord: SellerRecord = {
  sellingDays: 60, deliveredDays: 50, renewals: null,
  claims: { total: 4, sellerRefunds: 1, adminRefunds: 1, timeouts: 1, rejected: 1, medianResponseMs: null },
};
const offer = { steady: true, privateDays: 0, sellerRecord };

test("both shops send the exact condition described by the one-time alert", () => {
  for (const [family, daily, whole] of [
    ["anthropic", "能买到每天 $30 的 Claude 额度时通知一次", "能整租 Claude 时通知一次"],
    ["", "能买到每天 $30 的额度时通知一次", "能整租时通知一次"],
  ] as const) {
    const provider = family ? { provider: family } : {};
    const quota = shareAlertCriteria(30, false, family);
    const rent = shareAlertCriteria(WHOLE, true, family);
    assert.deepEqual(quota, { whole: false, dailyUsd: 30, ...provider });
    assert.deepEqual(rent, { whole: true, ...provider });
    assert.equal(shareAlertText(quota, familyKeyName, zh), daily);
    assert.equal(shareAlertText(rent, familyKeyName, zh), whole);
    const name = family ? "Claude " : "";
    assert.equal(shareAlertText(quota, familyKeyName, en), `Notify me once when I can buy $30 of ${name}quota per day.`);
    assert.equal(shareAlertText(rent, familyKeyName, en), `Notify me once when I can rent a whole ${name}Share.`);
  }
});

test("an incompatible tool comes before all six other warnings on a shared offer", () => {
  const all = { ...offer, steady: false, privateDays: 3 };
  const notes = { incompatibleTool: "Claude Code", burn: "用量偏高", limit: "官方限额", maintenance: "维护" };
  assert.deepEqual(shopReminder(all, zh, notes), { text: "用不了 Claude Code", more: 6 });
  assert.deepEqual(shopReminder(all, en, notes), { text: "Not for Claude Code", more: 6 });
  assert.deepEqual(shopReminder({ ...offer, sellerRecord: undefined }, en, { incompatibleTool: "Codex" }), {
    text: "Not for Codex", more: 0,
  });
});

test("the first shop warning wins and counts only the remaining visible warnings", () => {
  const all = { ...offer, privateDays: 3 };
  const notes = { burn: "用量偏高", limit: "官方限额", maintenance: "维护" };
  assert.deepEqual(shopReminder({ ...all, steady: false }, zh, notes), { text: "常中断", more: 5 });
  assert.deepEqual(shopReminder(all, zh, notes), { text: notes.burn, more: 4 });
  assert.deepEqual(shopReminder(all, zh, { ...notes, burn: null }), { text: notes.limit, more: 3 });
  assert.deepEqual(shopReminder(all, zh, { maintenance: notes.maintenance }), { text: "维护", more: 2 });
  assert.deepEqual(shopReminder(all, zh, {}), { text: "近 90 天私用 3 次", more: 1 });
});

test("only forced and timed-out refunds count, with no reminder for private or clean claims", () => {
  assert.deepEqual(shopReminder(offer, zh, {}), { text: "近 90 天退款 2 次", more: 0 });
  assert.deepEqual(shopReminder(offer, en, {}), { text: "2 refunds in 90 days", more: 0 });
  const claims = { total: 1, sellerRefunds: 0, adminRefunds: 1, timeouts: 0, rejected: 0, medianResponseMs: null };
  const withClaims = (claims: SellerRecord["claims"]) => ({ ...offer, sellerRecord: { ...sellerRecord, claims } });
  assert.deepEqual(shopReminder(withClaims(claims), en, {}), { text: "1 refund in 90 days", more: 0 });
  assert.equal(shopReminder(withClaims({ ...claims, adminRefunds: 0, sellerRefunds: 1 }), en, {}), null);
  assert.equal(shopReminder(withClaims({ pending: true }), zh, {}), null);
  assert.equal(shopReminder({ ...offer, sellerRecord: undefined }, zh, { burn: null, maintenance: null }), null);
});

test("a qualifying Share warns in both languages and keeps the other reminders", () => {
  const item = { ...offer, answered: true };
  assert.deepEqual(shopReminder(item, zh, {}), { text: "近 7 天有请求由别的模型回答", more: 1 });
  assert.deepEqual(shopReminder({ ...item, steady: false }, en, {}), {
    text: "Another model answered some requests in the last 7 days", more: 2,
  });
  assert.deepEqual(shopReminder(item, zh, { incompatibleTool: "Codex" }), { text: "用不了 Codex", more: 2 });
  assert.equal(shopReminder({ ...item, answered: false, sellerRecord: undefined }, zh, {}), null);
});
