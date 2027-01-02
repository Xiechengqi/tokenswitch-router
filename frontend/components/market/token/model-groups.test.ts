import assert from "node:assert/strict";
import test from "node:test";
import type { Model } from "./common";
import { capabilityText, modelGroups, offerStatus, readyPercent, setupAlternatives } from "./model-groups";
import type { UsageView } from "./usage-view";

const offer = (supplier: string, model: string, ppm: number, rest: Partial<Model> = {}) =>
  ({
    supplier,
    model,
    coefficientPpm: ppm,
    quote: "q",
    price: { rates: { "standard/base": { input: "1", output: "1", cacheRead: "0", cacheWrite5m: null, cacheWrite1h: null } }, longContextThreshold: null, longContextInclusive: false },
    available: 1,
    busy: 0,
    sampleMinutes: 0,
    availableMinutes: 0,
    busyMinutes: 0,
    ...rest,
  }) as Model;

test("setup alternatives use the requested API and show at most three distinct ready models", () => {
  const rows = [
    offer("a", "unavailable", 1, { api: "messages", available: 0 }),
    offer("a", "unpriced", 1, { api: "messages", quote: undefined }),
    offer("a", "other", 1, { api: "chat" }),
    offer("b", "one", 300000, { api: "messages" }),
    ...["one", "two", "three", "four"].map((name) => offer("a", name, 100000, { api: "messages" })),
  ];
  assert.deepEqual(setupAlternatives(rows, true, "messages").map((m) => [m.model, m.supplier]),
    [["one", "a"], ["two", "a"], ["three", "a"]]);
  assert.deepEqual(setupAlternatives(rows, true, "responses"), []);
  assert.deepEqual(setupAlternatives(rows, false, "messages"), []);
});

test("a model is listed once, led by the cheapest supplier that can serve now", () => {
  const groups = modelGroups(
    [
      offer("a", "one", 300000),
      offer("b", "two", 100000, { available: 0 }),
      offer("c", "one", 100000, { available: 0, busy: 1 }),
      offer("d", "one", 200000),
      offer("e", "one", 50000, { price: null }),
    ],
    true,
  );
  assert.deepEqual(
    groups.map((g) => [g.model, g.status, g.offers.map((m) => m.supplier).join("")]),
    [
      ["one", "ready", "dace"],
      ["two", "offline", "b"],
    ],
  );
});

test("a paused market keeps the price order and puts unpriced offers last", () => {
  const [group] = modelGroups(
    [offer("a", "one", 1, { price: null }), offer("b", "one", 9), offer("c", "one", 3)],
    false,
  );
  assert.equal(group.status, "paused");
  assert.equal(group.offers.map((m) => m.supplier).join(""), "cba");
});

test("an offer without a quote cannot be bought", () => {
  assert.equal(offerStatus(offer("a", "one", 1, { quote: undefined }), true), "unpriced");
});

test("availability needs samples", () => {
  assert.equal(readyPercent(offer("a", "one", 1)), "—");
  assert.equal(readyPercent(offer("a", "one", 1, { sampleMinutes: 60, readyMinutes: 45 })), "75.0%");
  assert.equal(
    readyPercent(offer("a", "one", 1, { sampleMinutes: 60, availableMinutes: 60, busyMinutes: 30 })),
    "50.0%",
  );
});

test("fastest first token ranks the displayed supplier and puts missing samples last", () => {
  const speed = (ms: number) => ({ firstMsP50: ms, firstMsP90: 5000, samples: 5, tokensPerSecP50: null });
  const rows = [
    offer("a", "unknown", 1),
    offer("a", "slow", 1, { speed: speed(1200) }),
    offer("a", "fast", 1),
    offer("b", "fast", 1, { speed: speed(400) }),
    offer("c", "fast", 1, { speed: speed(200), available: 0 }),
  ];
  assert.deepEqual(modelGroups(rows, true, "first").map((g) => [g.model, g.offers[0].supplier]), [
    ["fast", "b"], ["slow", "a"], ["unknown", "a"],
  ]);
  assert.deepEqual(modelGroups(rows, true).map((g) => g.model), ["unknown", "slow", "fast"]);
  // At the same price the card shows the faster supplier. A lower price still wins.
  assert.deepEqual(modelGroups(rows, true)[2].offers.map((o) => o.supplier), ["b", "a", "c"]);
});

test("lowest price compares 100M estimates across models, including sub-cent differences", () => {
  const price = (input: string) => ({
    rates: { "standard/base": { input, output: "0", cacheRead: "0", cacheWrite5m: null, cacheWrite1h: null } },
    longContextThreshold: null, longContextInclusive: false,
  });
  const rows = [
    offer("a", "unpriced", 1, { price: null }),
    offer("a", "higher", 100_000, { price: price("1001") }),
    offer("b", "lower", 200_000, { price: price("500") }),
  ];
  assert.deepEqual(modelGroups(rows, true, "price").map((g) => g.model), ["lower", "higher", "unpriced"]);
});

test("lowest price goes by the chosen usage and leaves the leading supplier alone", () => {
  const price = (input: string, cacheRead: string) => ({
    rates: { "standard/base": { input, output: "1000000", cacheRead, cacheWrite5m: null, cacheWrite1h: null } },
    longContextThreshold: null, longContextInclusive: false,
  });
  const rows = [
    offer("a", "cheap-input", 1_000_000, { price: price("200000", "100000") }),
    offer("a", "cheap-cache", 1_000_000, { price: price("2000000", "10000") }),
    offer("b", "cheap-cache", 1_000_001, { price: price("1", "1") }),
  ];
  const own = { use: "mine" as const, mine: { asOfMs: 1, orders: 20, base: { freshInput: 100_000_000, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 }, long: { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 } } };
  const order = (sort: "price" | "default", view: UsageView) => modelGroups(rows, true, sort, view).map((g) => g.model + g.offers[0].supplier);
  assert.deepEqual(order("price", { use: "coding" }), ["cheap-cachea", "cheap-inputa"]);
  assert.deepEqual(order("price", { use: "calls" }), ["cheap-inputa", "cheap-cachea"]);
  assert.deepEqual(order("price", own), ["cheap-inputa", "cheap-cachea"]);
  for (const view of [{ use: "coding" }, { use: "calls" }, own] as const) {
    assert.deepEqual(order("default", view), ["cheap-inputa", "cheap-cachea"]);
  }
});

test("the card and drawer rank suppliers by discounted output price", () => {
  const dear = offer("dear", "same", 100_000);
  const cheap = offer("cheap", "same", 200_000);
  dear.price!.rates["standard/base"].output = "3000000";
  cheap.price!.rates["standard/base"].output = "1000000";
  for (const sort of ["default", "price"] as const) {
    assert.deepEqual(modelGroups([dear, cheap], true, sort)[0].offers, [cheap, dear]);
  }
});

test("a supplier whose sellers all report high usage goes by its actual price", () => {
  const rows = [offer("a", "one", 100_000, { burnMilli: 2400 }), offer("b", "one", 200_000), offer("c", "two", 210_000)];
  const one = (list: Model[]) => modelGroups(list, true, "price").find((g) => g.model === "one")!.offers.map((m) => m.supplier).join("");
  assert.equal(one(rows), "ba");
  assert.equal(one(rows.map((m) => ({ ...m, burnMilli: null }))), "ab");
  const cards = modelGroups([rows[0], rows[2]].map((m) => ({ ...m, estimateMixes: { coding: null, calls: null } }) as Model), true, "price");
  assert.deepEqual(cards.map((g) => g.model), ["two", "one"]);
});

test("model details hide unknown capabilities and only describe declared inputs", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.equal(capabilityText({}, en), "");
  assert.equal(capabilityText({ contextWindow: 272000, inputs: ["text", "image"] }, zh), "上下文 272K · 支持图片");
  assert.equal(capabilityText({ inputs: ["text"], tools: false }, en), "Text only · No tools");
});
