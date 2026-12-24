import assert from "node:assert/strict";
import test from "node:test";
import { choices, cost, DAY, dayFee, downOn, duration, HOUR, lowest, money, nearest, nextReset, parallel, planName, refusal, sorted, used, type Item } from "./model";

const item = (over: Partial<Item> = {}): Item => ({
  id: "a", shareName: "a7", appType: "codex", providerType: "codex_oauth", providerIdentity: null,
  subscriptionLevel: null, models: [], totalDailyUsd: 300, availableDailyUsd: 120, soldParts: [60, 120],
  minDailyUsd: 30, rateMilli: 40, maxParallel: 10, maxBuyers: 10, uptimeMilli: 1000, uptimeDays: [],
  steady: true, blockedReason: null, trial: true, own: false, subscriptionId: null, ...over,
});

test("prices match the ledger to the unit", () => {
  assert.equal(cost(30, 50), 45n * 8_640_000n);
  assert.equal(money(cost(30, 50)), "$45.00");
  assert.equal(money(cost(20, 48)), "$28.80");
  assert.equal(money(cost(1000, 1000)), "$30,000.00");
  assert.equal(money(dayFee(30, 1)), "$0.03");
  assert.equal(money(dayFee(5, 1)), "$0.005");
  assert.equal(money("1"), "<$0.001");
  assert.equal(money("0"), "$0.00");
  assert.equal(money(-cost(30, 50)), "−$45.00");
  assert.equal(used("12345678901234"), 12.34);
  assert.equal(used(null), 0);
});

test("only amounts that leave a sellable rest are offered", () => {
  assert.deepEqual(choices(item({ availableDailyUsd: 65 })), [30, 35, 65]);
  assert.deepEqual(choices(item({ availableDailyUsd: 25 })), []);
  assert.equal(nearest([30, 35, 65], 60), 65);
  assert.equal(nearest([], 60), undefined);
});

test("the amount decides without the server, everything else comes from it", () => {
  assert.equal(refusal(item(), 30), null);
  assert.equal(refusal(item(), 120), null);
  assert.equal(refusal(item(), 25), "below_minimum");
  assert.equal(refusal(item(), 125), "not_enough");
  assert.equal(refusal(item(), 100), "remainder");
  assert.equal(refusal(item({ availableDailyUsd: 20 }), 30), "sold_out");
  assert.equal(refusal(item({ maxBuyers: 2 }), 30), "buyers_full");
  // The server judged another amount: its answer about that amount is stale.
  assert.equal(refusal(item({ blockedReason: "not_enough" }), 30), null);
  assert.equal(refusal(item({ blockedReason: "share_offline" }), 25), "share_offline");
});

test("offers that break down come last and never set the lowest price", () => {
  const cheap = item({ id: "cheap", rateMilli: 20, steady: false, uptimeMilli: 700, availableDailyUsd: 200 });
  const good = item({ id: "good", rateMilli: 40 });
  const dear = item({ id: "dear", rateMilli: 50, uptimeMilli: null });
  const ids = (by: Parameters<typeof sorted>[1]) => sorted([cheap, dear, good], by).map((o) => o.id);
  assert.deepEqual(ids("price"), ["good", "dear", "cheap"]);
  assert.deepEqual(ids("uptime"), ["good", "dear", "cheap"]);
  assert.deepEqual(ids("left"), ["cheap", "good", "dear"]);
  assert.equal(lowest([cheap, dear, good]), 40);
  assert.equal(lowest([cheap]), 20);
});

test("plans read the same however a provider spells them", () => {
  const identity = { schemaVersion: 1, category: "openai", displayName: "ChatGPT OAuth", catalogVersion: "1" } as const;
  const name = (subscriptionLevel: string | null, providerIdentity: Item["providerIdentity"] = identity) =>
    planName({ subscriptionLevel, providerIdentity, providerType: "codex_oauth" });
  assert.equal(name("ChatGPT Pro 20x"), "ChatGPT Pro 20x");
  assert.equal(name("claude_max_20x"), "Claude Max 20x");
  assert.equal(name("plus"), "ChatGPT Plus");
  assert.equal(name("Pro 20x"), "ChatGPT Pro 20x");
  assert.equal(name("SuperGrok Heavy", { ...identity, category: "xai" }), "SuperGrok Heavy");
  assert.equal(name(null), "ChatGPT OAuth");
  assert.equal(name(null, null), "codex_oauth");
});

test("time and concurrency", () => {
  const w = (zh: string) => zh;
  assert.equal(duration(90 * 60_000, w), "1 小时 30 分");
  assert.equal(duration(2 * HOUR, w), "2 小时");
  assert.equal(duration(59_000, w), "1 分钟");
  assert.equal(nextReset(DAY), 2 * DAY);
  assert.equal(parallel(15, 10), 4);
  assert.equal(parallel(30, 10), 5);
  assert.equal(parallel(500, 10), 10);
  const outages = [{ startedMs: DAY - HOUR, endedMs: DAY + HOUR, reason: "" }, { startedMs: DAY + 5 * HOUR, endedMs: null, reason: "" }];
  assert.equal(downOn(outages, 1, DAY + 7 * HOUR), 3 * HOUR);
  assert.equal(downOn(outages, 0, DAY + 7 * HOUR), HOUR);
});
