import test from "node:test";
import assert from "node:assert/strict";
import {
  alertCriteriaText, canonicalAlertCriteria, sameAlertCriteria, readAlertIntent,
  MARKET_ALERT_INTENT_KEY, type AlertWords,
} from "./messages";

const zh: AlertWords = (z) => z;
const en: AlertWords = (_z, e) => e;

test("canonical criteria fold meaningless differences away", () => {
  assert.deepEqual(canonicalAlertCriteria("token", {}), {});
  assert.deepEqual(canonicalAlertCriteria("token", { model: "m" }), { model: "m" });
  // A country implies its continent: one demand, one key.
  assert.deepEqual(canonicalAlertCriteria("client", { country: "us", continent: "europe" }), { country: "US" });
  assert.deepEqual(canonicalAlertCriteria("client", {}), {});
  assert.deepEqual(canonicalAlertCriteria("share", { whole: true }), { whole: true });
  assert.deepEqual(canonicalAlertCriteria("share", { whole: false, dailyUsd: 30, provider: "anthropic" }), { whole: false, dailyUsd: 30, provider: "anthropic" });
  // The raw providerType is not a condition any more: only the family key is.
  assert.deepEqual(canonicalAlertCriteria("share", { whole: false, dailyUsd: 30, providerType: "claude" }), { whole: false, dailyUsd: 30 });
  assert.deepEqual(canonicalAlertCriteria("voucher", {}), {});
  assert.deepEqual(canonicalAlertCriteria("voucher", { amountUsd: 33 }), { amountUsd: 33 });
  assert.deepEqual(canonicalAlertCriteria("voucher", { amountUsd: 2.5 }), {});
});

test("criteria equality is key-order independent", () => {
  assert.ok(sameAlertCriteria("share", { whole: false, dailyUsd: 30, provider: "c" }, { provider: "c", dailyUsd: 30, whole: false }));
  assert.ok(!sameAlertCriteria("share", { whole: true }, { whole: false, dailyUsd: 30 }));
  assert.ok(sameAlertCriteria("client", { country: "US", continent: "asia" }, { country: "US" }));
  assert.ok(sameAlertCriteria("token", {}, { model: "" }));
});

test("criteria text reads naturally in both languages", () => {
  const names = { providerName: (key: string) => key === "anthropic" ? "Claude" : key, countryName: (code: string) => code === "US" ? "美国" : code };
  assert.equal(alertCriteriaText("share", { whole: false, dailyUsd: 30, provider: "anthropic" }, zh, names), "每天 $30 的 Claude");
  assert.equal(alertCriteriaText("share", { whole: false, dailyUsd: 30, provider: "anthropic" }, en, names), "Claude, $30 a day");
  assert.equal(alertCriteriaText("share", { whole: false, dailyUsd: 30 }, zh), "每天 $30");
  assert.equal(alertCriteriaText("share", { whole: true, provider: "anthropic" }, zh, names), "整租 Claude");
  assert.equal(alertCriteriaText("share", { whole: true }, en), "A whole Share");
  assert.equal(alertCriteriaText("token", {}, en), "Any model");
  assert.equal(alertCriteriaText("token", { model: "m" }, zh), "模型 m");
  // Country names render localized, never as raw ISO codes.
  assert.equal(alertCriteriaText("client", { country: "US" }, zh, names), "美国的 Client");
  assert.equal(alertCriteriaText("client", { country: "US" }, zh), "US的 Client");
  assert.equal(alertCriteriaText("client", { continent: "asia" }, en), "A Client in Asia");
  assert.equal(alertCriteriaText("client", {}, zh), "任何地区的 Client");
  assert.equal(alertCriteriaText("voucher", {}, zh), "任意卡密");
  assert.equal(alertCriteriaText("voucher", {}, en), "Any voucher card");
  assert.equal(alertCriteriaText("voucher", { amountUsd: 33 }, zh), "够 $33 的卡密");
  assert.equal(alertCriteriaText("voucher", { amountUsd: 33 }, en), "Vouchers for $33 or more");
});

test("voucher notification copy is exact in both languages", async () => {
  const { voucherAlertNotificationText } = await import("./messages");
  assert.deepEqual(voucherAlertNotificationText({ amountUsd: 33 }, zh), {
    title: "卡密有货了",
    body: "有够 $33 的卡密在售，去看看。先到先得，不预留。",
  });
  assert.deepEqual(voucherAlertNotificationText({ amountUsd: 33 }, en), {
    title: "Vouchers are on sale",
    body: "Vouchers for $33 or more are on sale. First come, first served; nothing is reserved.",
  });
  assert.equal(voucherAlertNotificationText({}, zh).body, "有卡密在售，去看看。先到先得，不预留。");
});

test("stored intents expire after ten minutes and reject junk", () => {
  const store = new Map<string, string>();
  const sessionStorageShim = {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => void store.set(key, value),
    removeItem: (key: string) => void store.delete(key),
  };
  (globalThis as Record<string, unknown>).sessionStorage = sessionStorageShim;
  const now = Date.now();
  store.set(MARKET_ALERT_INTENT_KEY, JSON.stringify({ market: "share", criteria: { whole: true }, at: now - 5 * 60_000 }));
  assert.equal(readAlertIntent(now)?.market, "share");
  store.set(MARKET_ALERT_INTENT_KEY, JSON.stringify({ market: "share", criteria: { whole: true }, at: now - 11 * 60_000 }));
  assert.equal(readAlertIntent(now), null);
  store.set(MARKET_ALERT_INTENT_KEY, JSON.stringify({ market: "voucher", criteria: { amountUsd: 33 }, at: now }));
  assert.equal(readAlertIntent(now)?.market, "voucher");
  store.set(MARKET_ALERT_INTENT_KEY, JSON.stringify({ market: "mars", criteria: {}, at: now }));
  assert.equal(readAlertIntent(now), null);
  store.set(MARKET_ALERT_INTENT_KEY, "not json");
  assert.equal(readAlertIntent(now), null);
  store.set(MARKET_ALERT_INTENT_KEY, JSON.stringify({ market: "token", criteria: [], at: now }));
  assert.equal(readAlertIntent(now), null);
  delete (globalThis as Record<string, unknown>).sessionStorage;
});
