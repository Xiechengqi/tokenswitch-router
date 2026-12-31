import assert from "node:assert/strict";
import test from "node:test";
import { moved, tableOrder, type RouteTable, type RouteTableRow } from "./route-table-model";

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
