import assert from "node:assert/strict";
import test from "node:test";
import { clientHistoryFocus, compareAccountRecords, emptyListingMarkets, keptAfterFailure, type AccountRecordOrder } from "./account-market-records";

test("account records prioritize work, upcoming expiry, then newest history", () => {
  const rows: AccountRecordOrder[] = [
    { id: "old", ended: true, updatedAt: "2026-01-01" },
    { id: "permanent", expiresAt: null },
    { id: "later", expiresAt: "2026-03-01" },
    { id: "urgent", attention: true, ended: true },
    { id: "soon", expiresAt: "2026-02-01" },
    { id: "recent", ended: true, updatedAt: "2026-01-02" },
  ];
  assert.deepEqual(rows.sort(compareAccountRecords).map(row => row.id), ["urgent", "soon", "later", "permanent", "recent", "old"]);
});
test("incomplete dates keep deterministic ID order instead of NaN", () => {
  assert.ok(compareAccountRecords({ id: "a", expiresAt: "bad" }, { id: "b" }) < 0);
  assert.equal(compareAccountRecords({ id: "a" }, { id: "a" }), 0);
});

test("pending or failed listing reads never produce an empty state, including after a refresh", () => {
  assert.deepEqual(emptyListingMarkets({ share: {} }), []);
  assert.deepEqual(emptyListingMarkets({ token: { error: "offline" } }), []);
  assert.deepEqual(emptyListingMarkets({ client: { count: 0, error: true } }), []);
  const empty = { count: 0 };
  const failed = { count: 0, error: new Error("denied") };
  assert.deepEqual(emptyListingMarkets({ share: failed, token: empty, client: empty, legacy: empty }), ["token", "client"]);
  assert.ok(!emptyListingMarkets({ share: empty, token: empty, client: empty, legacy: failed }).includes("all"));
});

test("a failed refresh keeps the last answer unless access was taken away", () => {
  const data = [1];
  assert.equal(keptAfterFailure(data, new TypeError("offline")), data);
  assert.equal(keptAfterFailure(data, { status: 503 }), data);
  for (const status of [401, 403]) assert.equal(keptAfterFailure(data, { status }), undefined);
});

test("an empty account has one empty state and a filtered market keeps its own link", () => {
  const empty = { count: 0 };
  const all = { share: empty, token: empty, client: empty, legacy: empty };
  assert.deepEqual(emptyListingMarkets(all), ["all"]);
  assert.deepEqual(emptyListingMarkets({ ...all, legacy: {} }), []);
  assert.deepEqual(emptyListingMarkets({ token: empty }), ["token"]);
  assert.deepEqual(emptyListingMarkets({ ...all, legacy: { count: 1 } }), ["share", "token", "client"]);
  assert.deepEqual(emptyListingMarkets({ ...all, share: { count: 13 }, token: { count: 5 }, client: { count: 1 } }), []);
});

test("Client history opens for an old rental or termination and focuses the table row", () => {
  const current = [{ id: "live", listingId: "listing", terminationId: null }];
  const history = [{ id: "past", listingId: "old", terminationId: "exit" }];
  for (const focus of ["past", "exit", "old"]) {
    assert.deepEqual(clientHistoryFocus(current, history, focus), { open: true, currentKey: null, historyKey: "past" });
  }
  assert.deepEqual(clientHistoryFocus(current, history, "listing"), { open: false, currentKey: "live", historyKey: null });
  assert.equal(clientHistoryFocus(current, [], "past").open, false);
  assert.equal(clientHistoryFocus(current, history, null).open, false);
});
