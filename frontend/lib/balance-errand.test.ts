import assert from "node:assert/strict";
import test from "node:test";
import {
  BALANCE_ERRAND_TTL_MS,
  clearBalanceErrand,
  errandMissingUnits,
  readBalanceErrand,
  saveBalanceErrand,
} from "./balance-errand";
import { WALLET_UPCOMING_HREF } from "./dashboard-nav";
import en from "./i18n-catalogs/en/settings";
import zh from "./i18n-catalogs/zh-CN/settings";
import { safeMarketReturnPath } from "./market-wallet-money";
import { walletMessagesEn, walletMessagesZh } from "./wallet-messages";

const actor = "user-1";
const draft = {
  requiredUnits: "259200000",
  returnPath: "/share-market/?view=catalog&buy=offer-1&dailyUsd=30&start=now",
  label: "Claude Max $30/day",
};

function storage() {
  const data = new Map<string, string>();
  return {
    get length() { return data.size; },
    clear: () => data.clear(),
    getItem: (key: string) => data.get(key) ?? null,
    key: (index: number) => [...data.keys()][index] ?? null,
    removeItem: (key: string) => { data.delete(key); },
    setItem: (key: string, value: string) => { data.set(key, String(value)); },
  } satisfies Storage;
}

function withStorage<T>(value: Storage, fn: () => T) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value });
  try { return fn(); } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous);
    else delete (globalThis as { localStorage?: Storage }).localStorage;
  }
}

test("balance errand round trips for its user only", () => withStorage(storage(), () => {
  const now = Date.now();
  const saved = saveBalanceErrand(actor, draft, now);
  assert.deepEqual(saved, { ...draft, savedAt: now });
  assert.deepEqual(readBalanceErrand(actor, now), saved);
  assert.equal(readBalanceErrand("user-2", now), null);
  clearBalanceErrand(actor, "/client-market/?focus=client-1");
  assert.deepEqual(readBalanceErrand(actor, now), saved, "another checkout does not clear it");
  clearBalanceErrand(actor, "/share-market/?view=catalog&buy=offer-1&");
  assert.equal(readBalanceErrand(actor, now), null);
}));

test("old orders still read and the latest balance errand replaces them without a label", () => withStorage(storage(), () => {
  const old = { ...draft, savedAt: 1000 };
  localStorage.setItem(`tokenswitch.balanceErrand.${actor}`, JSON.stringify(old));
  assert.deepEqual(readBalanceErrand(actor, 1001), old);
  assert.equal(WALLET_UPCOMING_HREF, "/account/wallet/#upcoming-charges");
  assert.equal(safeMarketReturnPath(WALLET_UPCOMING_HREF), null);
  for (const returnPath of [WALLET_UPCOMING_HREF, "/token-market/?view=keys"]) {
    const balance = { kind: "balance" as const, requiredUnits: draft.requiredUnits, returnPath };
    assert.deepEqual(saveBalanceErrand(actor, balance, 1002), { ...balance, savedAt: 1002 });
    assert.deepEqual(readBalanceErrand(actor, 1002), { ...balance, savedAt: 1002 });
    assert.equal(readBalanceErrand("user-2", 1002), null);
    assert.equal(readBalanceErrand("", 1002), null);
  }
}));

test("only balance errands may return to the exact upcoming section or omit the label", () => withStorage(storage(), () => {
  assert.equal(saveBalanceErrand(actor, { ...draft, returnPath: WALLET_UPCOMING_HREF }), null);
  assert.equal(saveBalanceErrand(actor, { ...draft, label: undefined }), null);
  for (const returnPath of ["/account/wallet/", WALLET_UPCOMING_HREF + "x", "/account/security/", "https://evil.example/"]) {
    assert.equal(saveBalanceErrand(actor, { ...draft, kind: "balance", returnPath }), null);
  }
  for (const kind of ["order", "unknown", "", null]) {
    localStorage.setItem(`tokenswitch.balanceErrand.${actor}`, JSON.stringify({ ...draft, kind, savedAt: 1000 }));
    assert.equal(readBalanceErrand(actor, 1001), null);
  }
}));

test("a renewal cannot inflate the live shortfall and credit still reduces the saved need", () => {
  const units = (cents: number) => String(BigInt(cents) * 86_400n);
  const target = units(1_178 + 4_942);
  const afterRenewal = units(1_178 - 500);
  assert.equal(errandMissingUnits(target, afterRenewal, units(4_942)), units(4_942));
  assert.equal(errandMissingUnits(target, afterRenewal, null), "0", "no upcoming charges");
  assert.equal(errandMissingUnits(target, afterRenewal, undefined), units(5_442), "read failed");
  assert.equal(errandMissingUnits(target, units(1_178 + 4_750), units(4_942)), units(192));
  assert.equal(errandMissingUnits(target, units(6_121), undefined), "0");
});

test("balance-only copy is paired in both wallet sources and catalogs", () => {
  for (const key of ["balanceErrand.shortBalance", "balanceErrand.enough", "balanceErrand.return"] as const) {
    assert.equal(en[key], walletMessagesEn[key]);
    assert.equal(zh[key], walletMessagesZh[key]);
    assert.match(en[key], /[a-z]/i);
    assert.match(zh[key], /[\u4e00-\u9fff]/);
  }
});

test("expired, malformed and hostile errands do not read", () => withStorage(storage(), () => {
  assert.equal(saveBalanceErrand(actor, draft, 1000) !== null, true);
  assert.equal(readBalanceErrand(actor, 1000 + BALANCE_ERRAND_TTL_MS), null);
  for (const bad of [
    { ...draft, requiredUnits: "0" },
    { ...draft, requiredUnits: "1.5" },
    { ...draft, returnPath: "https://evil.example/share-market/" },
    { ...draft, returnPath: "//evil.example/share-market/" },
    { ...draft, returnPath: "/account/security/" },
    { ...draft, label: "" },
    { ...draft, label: "x".repeat(121) },
    { ...draft, label: "line\nbreak" },
  ]) assert.equal(saveBalanceErrand(actor, bad, 1000), null, JSON.stringify(bad));
}));

test("throwing storage fails closed", () => {
  const broken = {
    get length() { return 0; },
    clear() {},
    getItem() { throw new Error("denied"); },
    key() { return null; },
    removeItem() { throw new Error("denied"); },
    setItem() { throw new Error("denied"); },
  } satisfies Storage;
  withStorage(broken, () => {
    assert.equal(readBalanceErrand(actor), null);
    assert.equal(saveBalanceErrand(actor, draft), null);
    assert.doesNotThrow(() => clearBalanceErrand(actor));
  });
});
