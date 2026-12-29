import assert from "node:assert/strict";
import test from "node:test";
import { clientLeaseTerm, clientLeaseTermText, clientReclaimBannerKey, leaseExpiryTime, type ClientLeaseTermFields } from "./online-client-market";
import { clientMarketShopMessagesEn, clientMarketShopMessagesZh } from "./client-market-shop-messages";

const paidEnd = 1_769_904_000;
const ended = 1_767_229_200;
test("expiry warning uses a future deadline within 72 hours and keeps short terms readable", () => {
  const when = (seconds: number) => leaseExpiryTime(ended + seconds, "en", ended * 1000);
  assert.equal(when(72 * 3600 + 1), null);
  assert.equal(when(72 * 3600), "in 3 days");
  assert.equal(when(48 * 3600), "in 2 days");
  assert.equal(when(3600), "in 1 hour");
  assert.equal(when(60), "in 1 minute");
  assert.equal(when(0), null);
  assert.equal(leaseExpiryTime(null, "zh-CN"), null);
  assert.match(leaseExpiryTime(ended + 7200, "zh-CN", ended * 1000)!, /2\s*小时后/);
});

type Lease = ClientLeaseTermFields & { state: string; cyclePriceMinor: number };
const paid = (fields: Partial<Lease> = {}): Lease => ({ state: "active", cyclePriceMinor: 500, ...fields });
const free = (fields: Partial<Lease> = {}): Lease => ({ state: "active", cyclePriceMinor: 0, ...fields });

test("each rental kind gets one business date line", () => {
  const cases: [string, Lease, ReturnType<typeof clientLeaseTerm>][] = [
    ["trial", paid({ trialSecondsRemaining: 3600 }), { labelKey: "clientMarket.term.trial", params: { seconds: 3600 } }],
    ["trial while opening", paid({ state: "starting", trialSecondsRemaining: 60 }), { labelKey: "clientMarket.term.trial", params: { seconds: 60 } }],
    ["open-ended free", free(), { labelKey: "clientMarket.term.noEnd", params: {} }],
    ["fixed free", free({ termEndsAt: paidEnd }), { labelKey: "clientMarket.term.ends", params: { date: paidEnd } }],
    ["pending activation", paid({ state: "starting" }), { labelKey: "clientMarket.term.billingOnActivation", params: {} }],
    ["active, renews", paid({ paidThrough: paidEnd, nextChargeAt: paidEnd }), { labelKey: "clientMarket.term.nextCharge", params: { date: paidEnd } }],
    ["paused, deadline replaces old paid date", paid({ paidThrough: paidEnd, suspensionEndsAt: paidEnd + 86400 }), null],
    ["active, renewal off", paid({ paidThrough: paidEnd }), { labelKey: "clientMarket.term.paidThrough", params: { date: paidEnd } }],
    ["ending", paid({ state: "ending", paidThrough: paidEnd, endedAt: ended }), { labelKey: "clientMarket.term.ended", params: { date: ended } }],
    ["cleaning without a date", paid({ state: "cleaning", paidThrough: paidEnd }), { labelKey: "clientMarket.term.ending", params: {} }],
    ["released free", free({ state: "released", termEndsAt: paidEnd, endedAt: ended }), { labelKey: "clientMarket.term.ended", params: { date: ended } }],
    ["cut off while still active", paid({ endedAt: ended, nextChargeAt: paidEnd }), { labelKey: "clientMarket.term.ended", params: { date: ended } }],
    ["unrented listing", { state: "available", cyclePriceMinor: 500 }, null],
  ];
  for (const [name, lease, expected] of cases) assert.deepEqual(clientLeaseTerm(lease), expected, name);
});

test("a leaving rental never shows a next charge, even with a stale renewal date", () => {
  for (const state of ["ending", "cleaning", "released"]) {
    const term = clientLeaseTerm(paid({ state, paidThrough: paidEnd, nextChargeAt: paidEnd }));
    assert.notEqual(term?.labelKey, "clientMarket.term.nextCharge", state);
  }
});

test("term text formats dates and trial time with the caller's formats", () => {
  const t = (key: string, values?: Record<string, string | number>) =>
    (clientMarketShopMessagesEn as Record<string, string>)[key].replace(/\{(\w+)\}/g, (_, name) => String(values?.[name]));
  const date = (seconds: number) => `@${seconds}`;
  const duration = (seconds: number) => `${seconds / 3600}h`;
  assert.equal(clientLeaseTermText(clientLeaseTerm(paid({ paidThrough: paidEnd, nextChargeAt: paidEnd })), t, date, duration), `Next charge @${paidEnd}`);
  assert.equal(clientLeaseTermText(clientLeaseTerm(paid({ trialSecondsRemaining: 7200 })), t, date, duration), "Trial · 2h left");
  assert.equal(clientLeaseTermText(clientLeaseTerm(free()), t, date, duration), "No end date");
  assert.equal(clientLeaseTermText(null, t, date, duration), "");
});

test("a reclaim promises a refund only while paid time is left", () => {
  assert.equal(clientReclaimBannerKey(paidEnd - 1, paidEnd), "clientMarket.mine.reclaimBanner");
  for (const [at, paidThrough] of [[paidEnd, paidEnd], [paidEnd, null], [paidEnd, undefined]] as const) {
    const key = clientReclaimBannerKey(at, paidThrough);
    assert.equal(key, "clientMarket.mine.reclaimAtEndBanner");
    assert.doesNotMatch(clientMarketShopMessagesEn[key], /returned to your balance/);
    assert.doesNotMatch(clientMarketShopMessagesZh[key], /退回/);
  }
});

test("every term key exists in both languages", () => {
  const keys = Object.keys(clientMarketShopMessagesEn).filter((key) => key.startsWith("clientMarket.term."));
  assert.equal(keys.length, 8);
  for (const key of keys) assert.ok(key in clientMarketShopMessagesZh, key);
});
