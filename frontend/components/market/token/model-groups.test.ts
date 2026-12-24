import assert from "node:assert/strict";
import test from "node:test";
import type { Model } from "./common";
import { modelGroups, offerStatus, readyPercent } from "./model-groups";

const offer = (supplier: string, model: string, ppm: number, rest: Partial<Model> = {}) =>
  ({
    supplier,
    model,
    coefficientPpm: ppm,
    quote: "q",
    price: { rates: {}, longContextThreshold: null, longContextInclusive: false },
    available: 1,
    busy: 0,
    sampleMinutes: 0,
    availableMinutes: 0,
    busyMinutes: 0,
    ...rest,
  }) as Model;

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
