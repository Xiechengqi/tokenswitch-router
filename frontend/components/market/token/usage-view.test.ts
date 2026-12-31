import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { Model, Rates } from "./common";
import { offerHref, otherUses, ownSource, pickUse, readUse, saveUse, usageEstimate, usageHint, usageName, type Use } from "./usage-view";

const zh = (value: string) => value;
const en = (_: string, value: string) => value;
const none = { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 };
const gpt: Rates = { input: "2000000", output: "10000000", cacheRead: "100000", cacheWrite5m: null, cacheWrite1h: null };
const claude: Rates = { input: "4000000", output: "20000000", cacheRead: "200000", cacheWrite5m: "5000000", cacheWrite1h: "8000000" };
const offer = (model: string, rates: Partial<Rates> = {}, rest: Partial<Model> = {}) => ({
  model, supplier: "codex_oauth", coefficientPpm: 100_000, ...rest,
  price: { rates: { "standard/base": { ...(/claude/.test(model) ? claude : gpt), ...rates } }, longContextThreshold: null, longContextInclusive: false },
}) as Model;
const own = { asOfMs: 1_800_000_000_000, orders: 20, long: none,
  base: { ...none, freshInput: 40_000_000, cacheRead: 50_000_000, cacheWrite5m: 4_000_000, cacheWriteUnknown: 1_000_000, output: 5_000_000 } };
const total = (m: Model, use: Use, ppm?: number) => usageEstimate(m, { use, mine: own }, ppm)?.total;

test("the same offer costs $1.62 for coding and $24.00 for calls", () => {
  const sol = offer("gpt-6.1-sol");
  assert.equal(total(sol, "coding"), "$1.62");
  assert.equal(total(sol, "calls"), "$24.00");
  assert.equal(total(sol, "coding", 1_000_000), "$16.20");
  assert.equal(total(sol, "calls", 1_000_000), "$240.00");
  // Its list price has a write rate, but its receipts report no writes.
  assert.equal(total(offer("gpt-6.1-sol", { cacheWrite5m: "2500000" }), "coding"), "$1.62");
});

test("coding with Claude pays for cache writes", () => {
  // 0.4 × $0.40 + 92.7 × $0.02 + 6.3 × $0.50 + 0.6 × $2.00
  assert.equal(total(offer("claude-opus-5-6"), "coding"), "$6.36");
  assert.equal(total(offer("anthropic/claude-opus-5-6"), "coding"), "$6.36");
  const items = usageEstimate(offer("claude-opus-5-6"), { use: "coding" })!.items;
  assert.deepEqual(items.map((i) => [i.field, i.tokens]), [
    ["freshInput", 400_000], ["cacheRead", 92_700_000], ["cacheWrite5m", 6_300_000], ["output", 600_000],
  ]);
  // Only a one-hour rate: 6.3 × $0.80 instead of 6.3 × $0.50.
  assert.equal(total(offer("claude-opus-5-6", { cacheWrite5m: null }), "coding"), "$8.25");
  assert.equal(total(offer("claude-opus-5-6", { cacheWrite5m: null, cacheWrite1h: null }), "coding"), "$3.24");
  assert.equal(total(offer("claude-opus-5-6"), "calls"), "$48.00");
});

test("each usage reads its own sample", () => {
  const sample = (field: "freshInput" | "cacheRead") => ({ asOfMs: 1, base: { ...none, [field]: 100_000_000 }, long: none });
  const both = offer("gpt-6.1-sol", {}, { estimateMixes: { coding: sample("cacheRead"), calls: sample("freshInput") } });
  assert.equal(total(both, "coding"), "$1.00");
  assert.equal(total(both, "calls"), "$20.00");
  const one = offer("gpt-6.1-sol", {}, { estimateMixes: { coding: sample("cacheRead"), calls: null } });
  assert.equal(total(one, "calls"), "$24.00");
  assert.equal(usageEstimate(one, { use: "calls" })?.asOfMs, null);
});

test("a missing rate shows no price instead of a free item", () => {
  assert.equal(total(offer("gpt-6.1-sol", { cacheRead: null }), "coding"), undefined);
  assert.equal(total(offer("claude-opus-5-6", { cacheRead: null }), "coding"), undefined);
  assert.equal(total(offer("gpt-6.1-sol", { cacheRead: null }), "calls"), "$24.00");
  // The buyer's own usage never turns into somebody else's estimate.
  assert.equal(total(offer("gpt-6.1-sol", { cacheRead: null }), "mine"), undefined);
  assert.equal(total(offer("claude-opus-5-6", { cacheRead: null }), "mine"), undefined);
  assert.equal(usageEstimate(offer("gpt-6.1-sol"), { use: "mine", mine: null }), null);
  assert.equal(usageEstimate({ ...offer("gpt-6.1-sol"), price: null }, { use: "calls" }), null);
});

test("own usage is repriced for every model", () => {
  // 40 × $0.40 + 50 × $0.02 + 4 × $0.50 + 1 × $0.80 + 5 × $2.00
  assert.equal(total(offer("claude-opus-5-6"), "mine"), "$29.80");
  // No write rate at all: those 5M are ordinary input. 45 × $0.20 + 50 × $0.01 + 5 × $1.00
  assert.equal(total(offer("gpt-6.1-sol"), "mine"), "$14.50");
});

test("the link wins over the last choice, then own usage, then coding", () => {
  assert.equal(pickUse("calls", "coding", true), "calls");
  assert.equal(pickUse("coding", "mine", true), "coding");
  assert.equal(pickUse(null, "calls", true), "calls");
  assert.equal(pickUse(null, "mine", true), "mine");
  assert.equal(pickUse(null, "mine", false), "coding");
  assert.equal(pickUse(null, null, true), "mine");
  for (const junk of ["", "mine", "CALLS", "calls ", "<script>", "__proto__", "constructor"]) {
    assert.equal(pickUse(junk, null, false), "coding", junk);
    assert.equal(pickUse(null, junk, false), "coding", junk);
    assert.equal(pickUse(junk, "calls", true), "calls", junk);
  }
});

test("the choice is kept for each user, and blocked storage changes nothing", () => {
  const saved = new Map<string, string>();
  const store = () => ({ getItem: (k: string) => saved.get(k) ?? null, setItem: (k: string, v: string) => void saved.set(k, v) });
  saveUse(store, "a", "calls");
  assert.equal(readUse(store, "a"), "calls");
  assert.equal(readUse(store, "b"), null);
  assert.equal(readUse(store), null);
  const blocked = () => { throw new Error("SecurityError"); };
  assert.equal(readUse(blocked, "a"), null);
  assert.doesNotThrow(() => saveUse(blocked, "a", "calls"));
});

test("the other usages carry their totals and skip what cannot be priced", () => {
  const sol = offer("gpt-6.1-sol");
  assert.deepEqual(otherUses(sol, { use: "coding" }), [{ use: "calls", total: "$24.00" }]);
  assert.deepEqual(otherUses(sol, { use: "calls", mine: own }), [{ use: "mine", total: "$14.50" }, { use: "coding", total: "$1.62" }]);
  assert.deepEqual(otherUses(offer("gpt-6.1-sol", { cacheRead: null }), { use: "calls" }), []);
});

test("a shared link names a public usage, never the buyer's own", () => {
  assert.equal(offerHref("a/b", "calls"), "/token-market/?offer=a%2Fb&use=calls");
  assert.equal(offerHref("a/b", "mine"), "/token-market/?offer=a%2Fb");
});

test("every usage has a name and an explanation in both languages", () => {
  assert.deepEqual((["coding", "calls", "mine"] as const).map((use) => usageName(use, zh)), ["写代码", "程序调用", "我的用法"]);
  assert.deepEqual((["coding", "calls", "mine"] as const).map((use) => usageName(use, en)), ["Coding tools", "API calls", "My usage"]);
  assert.equal(usageHint({ use: "mine", mine: own }, zh), "你近 30 天 20 单的实际用量。");
  assert.equal(ownSource(zh, 500), "你最近 500 单");
  for (const use of ["coding", "calls"] as const) for (const w of [zh, en]) assert.ok(usageHint({ use }, w));
});

test("the home page sends program calls to their own prices, and nobody else", () => {
  const guide = readFileSync(new URL("../guide/market-guide.tsx", import.meta.url), "utf8");
  assert.equal(guide.match(/use=calls/g)?.length, 1);
  assert.match(guide, /key: "token",[^}]*buy: "\?use=calls",[^}]*Occasional use, or calls from a program/);
});
