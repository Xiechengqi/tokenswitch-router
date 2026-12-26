import assert from "node:assert/strict";
import test from "node:test";
import { availableGuideDailies, compareMarkets, nearestGuideDaily, shareBreakEvenDays, tokenCostCents } from "./compare";
import { moneyCents } from "../daily/model";

test("the default ChatGPT example matches hand arithmetic", () => {
  const result = compareMarkets({ dailyUsd: 30, days: 22, tokenPpm: 100_000, shareCents: 2_520 });
  assert.equal(result.tokenCents, 6_600);
  assert.equal(result.shareCents, 2_520);
  assert.equal(result.cheaper, "share");
  assert.equal(result.savingsCents, 4_080);
  assert.equal(result.breakEvenDays, 9);
  assert.equal(moneyCents(result.tokenCents), "$66.00");
  assert.equal(moneyCents(result.shareCents), "$25.20");
  assert.equal(moneyCents(result.savingsCents), "$40.80");
});

test("changing the amount or day count reprices Token immediately", () => {
  for (const [dailyUsd, cents22] of [
    [15, 3_300],
    [30, 6_600],
    [60, 13_200],
    [120, 26_400],
  ] as const) {
    assert.equal(tokenCostCents(dailyUsd, 22, 100_000), cents22);
  }
  assert.equal(tokenCostCents(30, 1, 100_000), 300);
  assert.equal(tokenCostCents(30, 30, 100_000), 9_000);
});

test("the break-even day is the first day Token strictly costs more", () => {
  assert.equal(shareBreakEvenDays(30, 100_000, 2_520), 9);
  assert.equal(shareBreakEvenDays(30, 100_000, 3_000), 11);
  assert.equal(shareBreakEvenDays(15, 100_000, 4_500), null);
  assert.equal(shareBreakEvenDays(15, 100_000, 4_499), 30);
  const result = compareMarkets({ dailyUsd: 15, days: 30, tokenPpm: 100_000, shareCents: 4_500 });
  assert.equal(result.cheaper, "tie");
  assert.equal(result.breakEvenDays, null);
});

test("fractional coefficients round once to whole cents and ties are explicit", () => {
  assert.equal(tokenCostCents(15, 1, 333_333), 500);
  const tie = compareMarkets({ dailyUsd: 30, days: 10, tokenPpm: 100_000, shareCents: 3_000 });
  assert.equal(tie.cheaper, "tie");
  assert.equal(tie.savingsCents, 0);
});

test("the daily-tier fallback uses any priced tier and chooses the nearest one", () => {
  const family = { key: "openai", tokenPpm: 100_000, share: { "15": 1_260, "30": null, "60": 5_040, "120": null } };
  assert.deepEqual(availableGuideDailies(family), [15, 60]);
  assert.equal(nearestGuideDaily(availableGuideDailies(family), 30), 15);
  assert.equal(nearestGuideDaily(availableGuideDailies(family), 120), 60);
  assert.equal(nearestGuideDaily([], 30), undefined);
});
