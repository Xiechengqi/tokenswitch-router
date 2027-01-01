import assert from "node:assert/strict";
import test from "node:test";
import {
  budgetInput, budgetOver, compactUsd, exactUsd, median, meterShape, parseBudgetUsd, percentText, subscriptionUsageSummary, visibleUsage,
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

function usage(usedMicros: number, budgetMicros?: number, partial = false): SubscriptionUsage {
  return {
    apps: ["codex"], providerType: "codex_oauth", asOf: 0, windows: [{ days: 7, usedMicros, budgetMicros, partial }],
  };
}

test("an idle account without a total takes no space", () => {
  assert.equal(visibleUsage(undefined).length, 0);
  assert.equal(visibleUsage([usage(0), usage(5), usage(0, 10)]).length, 2);
  assert.equal(subscriptionUsageSummary(undefined), undefined);
  assert.equal(subscriptionUsageSummary([]), undefined);
  assert.equal(subscriptionUsageSummary([usage(0)]), undefined);
});

test("the summary uses the seven-day window or labels the first window with its actual length", () => {
  const account = usage(32, 100);
  account.windows.unshift({ days: 30, usedMicros: 88.5 * USD });
  assert.deepEqual(subscriptionUsageSummary([account]), { days: 7, value: "32%", over: false });
  account.windows.pop();
  assert.deepEqual(subscriptionUsageSummary([account], "en"), { days: 30, value: "$88.50", over: false });
});

test("the summary marks minimum amounts and percentages and keeps overruns", () => {
  assert.deepEqual(subscriptionUsageSummary([usage(88.5 * USD, undefined, true)], "zh-CN"),
    { days: 7, value: "≥$88.50", over: false });
  assert.deepEqual(subscriptionUsageSummary([usage(231, 100, true)]), { days: 7, value: "≥231%", over: true });
  assert.deepEqual(subscriptionUsageSummary([usage(100, 100)]), { days: 7, value: "100%", over: false });
});

test("the summary prefers the highest percentage, then the largest amount if no totals exist", () => {
  assert.equal(subscriptionUsageSummary([usage(80, 200), usage(7, 10)])?.value, "70%");
  assert.equal(subscriptionUsageSummary([usage(0, 100), usage(88.5 * USD)])?.value, "0%");
  assert.equal(subscriptionUsageSummary([usage(USD), usage(88.5 * USD)], "en")?.value, "$88.50");
});
