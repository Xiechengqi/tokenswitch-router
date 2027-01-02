import assert from "node:assert/strict";
import test from "node:test";
import { commonRate, dailyTerms, defaultSelection, remainingSelection, totalError, type Progress } from "./list-many-model";
import { money, type Words } from "./model";
import { DEFAULT_SHARE_RATE_MILLI, listingSummary, sharedTerms } from "./spare";

const zh: Words = text => text;
const en: Words = (_, text) => text;
const share = (shareId: string, currentIssue: string | null = null) => ({ shareId, shareName: "Share " + shareId, currentIssue });

test("one healthy Share per capacity pool, even if the first one is offline", () => {
  const shares = [share("a", "share_offline"), share("b"), share("c"), share("d"), share("e", "quota_blocked")];
  const pools = new Map([["a", "one"], ["b", "two"], ["c", "one"], ["d", "one"], ["e", "three"]]);
  const { checked, sharedWith } = defaultSelection(shares, pools);
  assert.deepEqual(checked, ["b", "c"]);
  assert.deepEqual([...sharedWith], [["a", "Share c"], ["d", "Share c"]]);
});

test("empty pool IDs are independent, a missing dashboard row needs manual selection", () => {
  const shares = [share("a"), share("b"), share("missing")];
  const { checked, sharedWith } = defaultSelection(shares, new Map([["a", ""], ["b", ""]]));
  assert.deepEqual(checked, ["a", "b"]);
  assert.equal(sharedWith.size, 0);
});

test("only the first 50 eligible accounts are checked in display order", () => {
  const shares = Array.from({ length: 55 }, (_, i) => share(String(i), i === 1 ? "share_offline" : null));
  const pools = new Map(shares.map(({ shareId: id }) => [id, id === "2" ? "0" : id]));
  const { checked } = defaultSelection(shares, pools);
  assert.deepEqual(checked, ["0", ...shares.slice(3, 52).map(s => s.shareId)]);
});

test("30 days of quota and commission use the same ledger units as a single listing", () => {
  const result = listingSummary([15, 35, 30], 50, 750);
  assert.equal(result.count, 3);
  assert.equal(result.total, 80);
  assert.equal(money(result.full!), "$120.00");
  assert.equal(money(result.fee!), "$9.00");
  assert.equal(money(result.net!), "$111.00");
  assert.equal(listingSummary([80], 50).net, null);
  assert.equal(listingSummary([80], null, 750).full, null);
  assert.equal(listingSummary([], 50, 0).net, 0n);
});

test("a daily total must cover the shared minimum and pass the offer amount rules", () => {
  assert.match(totalError(10, 15, zh)!, /至少.*\$15/);
  assert.match(totalError(15, 20, en)!, /at least \$20/);
  for (const total of [0, 19, 25.5, 100_005, NaN, Infinity]) assert.ok(totalError(total, 15, zh));
  for (const total of [15, 100_000]) assert.equal(totalError(total, 15, en), undefined);
});

test("the common rate follows matching defaults and falls back for a mixture", () => {
  assert.equal(commonRate([32, 32]), 32);
  assert.equal(commonRate([32, 70]), DEFAULT_SHARE_RATE_MILLI);
  assert.equal(commonRate([]), DEFAULT_SHARE_RATE_MILLI);
});

test("shared terms stay daily and only enable search on supported Shares", () => {
  const terms = sharedTerms({ minDailyUsd: 5 });
  const supported = { pricePicos: "100000", reason: null };
  assert.deepEqual(dailyTerms(terms, 60, 32, supported), {
    whole: false, totalDailyUsd: 60, minDailyUsd: 15, rateMilli: 32, trialEnabled: true, allowSevenDays: true, allowWebSearch: true,
  });
  assert.equal(dailyTerms(terms, 30, 32, { pricePicos: null, reason: "unsupported" }).allowWebSearch, false);
  assert.equal(dailyTerms(terms, 30, 32, undefined).allowWebSearch, false);
  assert.equal(dailyTerms({ ...terms, allowWebSearch: false }, 30, 32, supported).allowWebSearch, false);
});

test("a failed middle row is the only retry, and earlier successes stay out", () => {
  const results = new Map<string, Progress>([["a", "listed"], ["b", { error: "DAILY_OFFER_EXISTS" }], ["c", "listed"]]);
  const retry = remainingSelection(["a", "b", "c"], results);
  assert.deepEqual(retry, ["b"]);
  results.set("b", "listed");
  assert.deepEqual(remainingSelection(retry, results), []);
});
