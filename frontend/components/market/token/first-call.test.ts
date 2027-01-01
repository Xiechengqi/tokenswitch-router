import assert from "node:assert/strict";
import test from "node:test";
import type { KeyInfo, Model, Spend } from "./common";
import { offersByApi } from "./endpoints";
import { firstCall, firstKeyOffer, keyHint, openingOffer, trialOffer } from "./first-call";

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

const remaining = { remainingUnits: "864000", expiresMs: null, used: false };
const eligible: Spend = { level: "out", availableUnits: "0", hoursLeft: null, perDayUnits: "0", trial: remaining };
const offers = offersByApi([
  { model: "m", supplier: "a", api: "responses", trialAvailable: false },
  { model: "m", supplier: "b", api: "responses", trialAvailable: false },
  { model: "m", supplier: "b", api: "chat", trialAvailable: true },
] as Model[], "");

test("a trial on a secondary API of another supplier marks the model only for eligible buyers and guests", () => {
  assert.equal(trialOffer(offers), offers[1]);
  assert.equal(trialOffer(offers, "buyer", eligible), offers[1]);
  assert.equal(trialOffer([offers[0]], "buyer", eligible), undefined);
  assert.equal(trialOffer([offers[1]], "buyer", eligible), offers[1]);
  assert.equal(trialOffer(offers, "loading"), undefined);
  assert.equal(trialOffer(offers, "paid", { ...eligible, trial: null }), undefined);
  assert.equal(trialOffer(offers, "expired", { ...eligible, trial: { ...remaining, used: true } }), undefined);
  for (const level of ["ok", "low", "busy"] as const) {
    assert.equal(trialOffer(offers, "funded", { ...eligible, level }), undefined);
  }
});

test("the create button prefers a ready trial supplier, otherwise the first ready model", () => {
  const paid = { model: "m", supplier: "paid", price: {}, quote: "ok", available: 1 } as Model;
  const trial = { ...paid, supplier: "trial", trialAvailable: true };
  const full = { ...trial, model: "busy", available: 0, busy: 1 };
  const rows = [full, paid, trial];
  assert.equal(firstKeyOffer(rows), trial);
  assert.equal(firstKeyOffer(rows, "buyer", eligible), trial);
  assert.equal(firstKeyOffer(rows, "buyer", { ...eligible, trial: null }), paid);
  assert.equal(firstKeyOffer([full, paid]), paid);
  assert.equal(firstKeyOffer([full]), undefined);
});

test("a model opens on a trial supplier only when the default cannot offer a trial", () => {
  const [lead, trial] = offers;
  assert.equal(openingOffer(lead, trialOffer(offers, "buyer", eligible)), trial);
  assert.equal(openingOffer(lead, trialOffer(offers)), trial);
  assert.equal(openingOffer(lead, trialOffer(offers, "paid", { ...eligible, trial: null })), lead);
  assert.equal(openingOffer(lead, trialOffer([lead])), lead);
  const preferred = { ...trial, supplier: "preferred" };
  assert.equal(openingOffer(preferred, trial), preferred);
  assert.equal(openingOffer(lead, trial, lead), lead, "keep a manually chosen paid supplier on reopen");
  assert.equal(openingOffer(preferred, trial, lead), lead, "a new default cannot override a manual choice");
});

test("the first step names the trial badge and the correct next action in both languages", () => {
  const zh = (a: string) => a;
  const en = (_: string, b: string) => b;
  assert.equal(keyHint(zh, true, true), "点开标有「可试用」的模型，登录后创建 Key。");
  assert.equal(keyHint(en, true, true), "Open a model marked “Free trial”, then sign in to create a key.");
  assert.equal(keyHint(zh, false, true), "点开标有「可试用」的模型，再点“获取 API Key”。");
  assert.equal(keyHint(en, false, true), "Open a model marked “Free trial”, then choose “Get an API key”.");
  for (const guest of [true, false]) {
    assert.match(keyHint(zh, guest, false), /任意模型/);
    assert.match(keyHint(en, guest, false), /any model/);
  }
});
