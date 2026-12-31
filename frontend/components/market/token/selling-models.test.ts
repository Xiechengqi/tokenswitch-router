import assert from "node:assert/strict";
import test from "node:test";
import type { Supply } from "./common";
import type { RouteTable } from "./route-table-model";
import { trialDefault, sellingModels, soldModels } from "./selling-models";

const row = (shareId: string, model: string | undefined, patch: Partial<Supply> = {}) =>
  ({ shareId, model, reason: "ready", available: true, ...patch }) as Supply;
const on = { authorized: true, selected: true, eligible: true };
const off = { authorized: true, selected: false, eligible: true };
const table = (model: string, ...shares: string[]) =>
  ({ model, shares: shares.map((share) => ({ share })) }) as RouteTable;
const ids = (groups: Supply[][]) => groups.map((x) => x[0].shareId).join();

test("each model lists the Shares that sell it, could sell it, and cannot", () => {
  const groups = [
    [row("a", "one", on), row("a", "two", off)],
    [row("b", "two", on)],
    [row("c", "one"), row("c", "three")],
    [row("d", "one", { available: false, reason: "rental" })],
    [row("e", undefined, { available: false, reason: "verification_required" })],
  ];
  const models = sellingModels(groups, [table("two", "b"), table("one", "a")]);
  assert.deepEqual(
    models.map((x) => [x.model, !!x.table, ids(x.listed), ids(x.open), ids(x.blocked)]),
    [
      ["two", true, "b", "a", ""],
      ["one", true, "a", "c", "d"],
    ],
    "a model nobody of the seller sells has no entry, and a Share without models is in none",
  );
});

test("a listing without a place in the order still belongs to its models", () => {
  const waiting = [row("a", "one", { reason: "syncing" })];
  assert.deepEqual(sellingModels([waiting], []).map((x) => [x.model, x.table, ids(x.listed)]), [["one", undefined, "a"]]);
  // The order can know a Share under a model the offers no longer name.
  const [gone] = sellingModels([[row("b", "other", on)]], [table("old", "b")]);
  assert.deepEqual([gone.model, ids(gone.listed), ids(gone.open)], ["old", "b", ""]);
});

test("an ended listing keeps the models it sold before", () => {
  const schedule = { listedScope: [{ api: "chat", model: "two", supplier: "x", follow: false }] } as Supply["schedule"];
  assert.deepEqual(soldModels([row("a", "one", { ...off, schedule }), row("a", "two", { ...off, schedule })]), ["two"]);
  assert.deepEqual(soldModels([row("a", "one", off), row("a", "two", off)]), ["one", "two"]);
  assert.deepEqual(soldModels([row("a", undefined, { authorized: true })]), []);
});

test("busier Shares come first among those ready to list, and a stopped one is not offered", () => {
  const groups = [
    [row("a", "one", on)],
    [row("b", "one", { requests7d: 1 })],
    [row("c", "one", { requests7d: 9 })],
    [row("d", "two", { ...on, stopped: true }), row("d", "one", { ...off, stopped: true })],
  ];
  const one = sellingModels(groups, [table("one", "a")])[0];
  assert.deepEqual([ids(one.open), ids(one.blocked)], ["c,b", ""]);
});

test("only a new listing starts with free trials selected", () => {
  assert.equal(trialDefault(row("s", "m", { authorized: false })), true);
  assert.equal(trialDefault(row("s", "m", on)), false);
  assert.equal(trialDefault(row("s", "m", { ...on, schedule: { allowTrial: true } as Supply["schedule"] })), true);
  assert.equal(trialDefault(row("s", "m", { ...on, needsConsent: true })), false);
});
