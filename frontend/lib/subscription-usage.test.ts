import assert from "node:assert/strict";
import test from "node:test";
import {
  budgetInput, budgetOver, compactUsd, exactUsd, median, meterShape, parseBudgetUsd, percentText, visibleUsage,
  type SubscriptionUsage,
} from "./subscription-usage";

const USD = 1_000_000;

test("card amounts stay short and never call real use nothing", () => {
  assert.equal(compactUsd(0, "en"), "$0");
  assert.equal(compactUsd(3, "en"), "<$0.01");
  assert.equal(compactUsd(6.4 * USD, "en"), "$6.40");
  assert.equal(compactUsd(640.4 * USD, "en"), "$640");
  assert.equal(compactUsd(9_999.6 * USD, "en"), "$10K");
  assert.equal(compactUsd(21_428.57 * USD, "en"), "$21.4K");
  assert.equal(exactUsd(1000 * USD, "en"), "$1,000");
  assert.equal(exactUsd(4285.714286 * USD, "en"), "$4,285.71");
});

test("100% means the total was reached", () => {
  assert.equal(percentText(0, USD), "0%");
  assert.equal(percentText(1, USD), "<1%");
  assert.equal(percentText(0.999 * USD, USD), "99%");
  assert.equal(percentText(USD, USD), "100%");
  assert.equal(percentText(2.5 * USD, USD), "250%");
});

test("an overrun keeps its true size next to the total", () => {
  assert.deepEqual(meterShape(250, 1000), { within: 25, over: 0 });
  assert.deepEqual(meterShape(1000, 1000), { within: 100, over: 0 });
  assert.deepEqual(meterShape(2000, 1000), { within: 50, over: 50 });
});

test("budget input is dollars and cents, or empty", () => {
  assert.equal(parseBudgetUsd(" $1,000 "), 1000 * USD);
  assert.equal(parseBudgetUsd("0.29"), 290_000);
  assert.equal(parseBudgetUsd(""), undefined);
  for (const bad of ["0", "-1", "1.234", "abc", "1e3", "1000000.01", "1000001"]) assert.equal(parseBudgetUsd(bad), null, bad);
  assert.equal(parseBudgetUsd(budgetInput(2000.5 * USD)), 2000.5 * USD);
  assert.equal(budgetOver(1000 * USD, 7, 30), 4_285_714_286);
  assert.equal(median([]), undefined);
  assert.equal(median([1, 2, 9]), 2);
  assert.equal(median([1, 3]), 2);
});

test("an idle account without a total takes no space", () => {
  const usage = (usedMicros: number, budgetMicros?: number): SubscriptionUsage => ({
    apps: ["codex"], providerType: "codex_oauth", asOf: 0, windows: [{ days: 7, usedMicros, budgetMicros }],
  });
  assert.equal(visibleUsage(undefined).length, 0);
  assert.equal(visibleUsage([usage(0), usage(5), usage(0, 10)]).length, 2);
});
