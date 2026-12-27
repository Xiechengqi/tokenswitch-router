import assert from "node:assert/strict";
import test from "node:test";
import {
  BALANCE_ERRAND_TTL_MS,
  clearBalanceErrand,
  readBalanceErrand,
  saveBalanceErrand,
} from "./balance-errand";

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
