import assert from "node:assert/strict";
import test from "node:test";
import { cooldownsOf, modelStatus, moved, tableOrder, type RouteTable, type RouteTableRow } from "./route-table-model";

const row = (share: string, rank: number, next = false) => ({ share, rank, next }) as RouteTableRow;
const table = (...shares: RouteTableRow[]) => ({ model: "m", manual: false, shares }) as RouteTable;

test("a Share moves up or down past the others", () => {
  assert.deepEqual(moved(["a", "b", "c"], 2, 0), ["c", "a", "b"]);
  assert.deepEqual(moved(["a", "b", "c"], 0, 1), ["b", "a", "c"]);
});

test("a new order shows at once and keeps the places among other sellers", () => {
  const own = table(row("a", 2, true), row("b", 5));
  const next = tableOrder(own, ["b", "a"]);
  assert.deepEqual(
    next.shares.map((x) => [x.share, x.rank, x.next]),
    [
      ["b", 2, false],
      ["a", 5, false],
    ],
  );
  assert.equal(next.manual, true);
  // The automatic order, and Shares that came or went, are the server's to tell.
  assert.equal(tableOrder(own, []), own);
  assert.equal(tableOrder(own, ["a"]), own);
  assert.equal(tableOrder(own, ["a", "gone"]), own);
});

test("one line tells who is next, where a seller stands, or what stops a model", () => {
  const now = 1000;
  const at = (share: string, more: Partial<RouteTableRow>) =>
    ({ share, rank: 1, next: false, state: "excluded", until: null, cooldowns: { count: 0 }, ...more }) as RouteTableRow;
  const status = (own: boolean, ready: number, ...shares: RouteTableRow[]) => {
    const s = modelStatus({ ...table(...shares), ready }, own, now);
    return [s.kind, s.row?.share, ...(s.kind === "stopped" ? [s.all, s.back] : [])];
  };
  const resting = at("a", { state: "cooldown", until: 9000 });
  const ready = at("b", { state: "ready" });
  assert.deepEqual(status(false, 1, resting, { ...ready, next: true }), ["next", "b"]);
  // Right after a drag nothing is marked as next yet.
  assert.deepEqual(status(false, 1, resting, ready), ["next", "b"]);
  // Another seller comes first.
  assert.deepEqual(status(true, 2, resting, ready), ["place", "b"]);
  // The Share that is back first counts, then a full one, and a past time says nothing.
  assert.deepEqual(status(false, 0, at("x", {}), resting, at("c", { until: 2000 })), ["stopped", "c", true, true]);
  assert.deepEqual(status(false, 0, at("x", { until: 500 }), at("f", { state: "busy" })), ["stopped", "f", true, true]);
  assert.deepEqual(status(true, 3, at("x", {})), ["stopped", "x", false, false]);
  assert.deepEqual(status(false, 0, at("x", {})), ["stopped", "x", true, false]);
});

test("cooldowns of a model add up over its Shares", () => {
  const row = (count: number) => ({ cooldowns: { count } }) as RouteTableRow;
  assert.equal(cooldownsOf(table(row(6), row(0), row(2))), 8);
});
