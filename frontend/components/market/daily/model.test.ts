import assert from "node:assert/strict";
import test from "node:test";
import { marketTarget, offerParams } from "./route";
import { offerShare, poolShare } from "./share";
import { checkoutAdvice, dayAdvice, hoursFor } from "./guidance";
import { adjustPrefill, buyerUsage, canExpand, cardFit, charge, cheapest, choices, continuationReason, cost, coversOutage, currentQuota, dailyQuotaState, DAY, dayFee, downOn, duration, enableContinuation, filterFamilies, fitKey, HOUR, listedOffers, MAJOR_FAMILIES, money, monthPrice, nearest, nearestReplacement, nextQuota, nextReset, offerStatus, outageContinuation, outageDefault, overflowHalt, overflowLimit, overflowPrices, paidBuyers, parallel, parallelRange, planName, poolFull, poolMinimum, poolSections, quotaSize, rateOfMonth, refusal, remaining, renewalLoss, replacements, searchHint, searchStatus, searchTerms, selectedFamily, sellerLoad, shortDays, sorted, suggestedDailyUsd, unsoldModels, usageText, used, usedUp, valueRate, WHOLE, type Item, type Pool, type Subscription } from "./model";

test("web search terms show the actual price, exclusions and disabled reason in both languages", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.equal(searchTerms("30000000000", false, zh), "联网搜索：支持，每次从额度扣 $0.03。不含生图。");
  assert.equal(searchTerms(null, false, zh), "不支持联网搜索。不含生图。");
  assert.match(searchTerms("12000000000", false, en), /\$0\.012.*No image generation/);
  assert.match(searchTerms(null, false, en), /No web search/);
  assert.doesNotMatch(searchTerms("10000000000", true, en), /quota/);
  const upgrade = { pricePicos: null, reason: "client_upgrade_required" } as const;
  const unsupported = { pricePicos: null, reason: "unsupported" } as const;
  assert.match(searchHint(upgrade, false, zh), /升级 Client/);
  assert.match(searchHint(upgrade, false, en), /Update your Client/);
  assert.match(searchHint(unsupported, false, zh), /账号/);
  assert.match(searchHint(unsupported, false, en), /account/);
  assert.equal(searchHint({ pricePicos: "10000000000", reason: null }, false, zh), "用你的账号搜索，每次从买家额度扣 $0.01。");
  assert.equal(searchStatus({ allowWebSearch: true, webSearchPricePicos: "10000000000" }, zh), "可联网搜索，每次 $0.01");
  assert.equal(searchStatus({ allowWebSearch: true, webSearchPricePicos: null }, zh), "联网搜索暂不可用");
  assert.equal(searchStatus({ allowWebSearch: false, webSearchPricePicos: "10000000000" }, en), "No web search");
});

const item = (over: Partial<Item> = {}): Item => ({
  id: "a", allowSevenDays: true, shareName: "a7", appType: "codex", providerType: "codex_oauth", providerIdentity: null,
  subscriptionLevel: null, models: [], fixedModel: null, totalDailyUsd: 300, availableDailyUsd: 120, soldParts: [60, 120],
  minDailyUsd: 30, rateMilli: 40, whole: false, capacity: null, privateDays: 0, maxParallel: 10, maxBuyers: 10, uptimeMilli: 1000, uptimeDays: [],
  steady: true, blockedReason: null, trial: true, own: false, subscriptionId: null, ...over,
});

test("weekly and monthly purchases have the same daily price", () => {
  assert.equal(money(cost(30, 50, 7)), "$10.50");
  assert.equal(money(cost(30, 50)), "$45.00");
  const shared = offerShare(item({ rateMilli: 50 }), 30, (zh) => zh, 7);
  assert.match(shared.text, /7 天 \$10\.50/);
  assert.equal(shared.href, "/share-market/?offer=a&dailyUsd=30&days=7");
});

test("a price less a refund adds up on screen", () => {
  const total = cost(60, 28), refund = 285_437_000n;
  assert.deepEqual([money(total), money(refund), charge(total - refund)], ["$50.40", "$33.03", "$17.37"]);
  assert.deepEqual([charge(cost(30, 50)), charge(1n), charge(0n)], ["$45.00", "$0.01", "$0.00"]);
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


test("the bar uses the listing peak while advice uses the account and prefills only the local total", () => {
  const load = {
    days: 7, todayPicos: "88000000000000", avgPicos: "94000000000000", peakPicos: "172000000000000",
    account: { shares: 2, soldDailyUsd: 360, listedDailyUsd: 400, peakPicos: "200000000000000" },
    advice: { kind: "room" as const, addDailyUsd: 35 },
  };
  const offer = { totalDailyUsd: 300, whole: false, status: "active" as const, load };
  const view = sellerLoad(offer)!;
  assert.equal(view.peakUsd, 172);
  assert.equal(usageText(view.account.peakPicos), "$200");
  assert.deepEqual(view.prefill, { totalDailyUsd: 335 });
  assert.equal(offer.totalDailyUsd, 300);
  const full = { ...load, advice: { kind: "full" as const } };
  assert.equal(sellerLoad({ ...offer, load: full })?.pause, true);
  assert.equal(sellerLoad({ ...offer, load: full, status: "paused" })?.pause, false);
  assert.equal(sellerLoad({ ...offer, load: { ...load, advice: { kind: "over" } } })?.prefill, undefined);
  assert.equal(sellerLoad({ ...offer, load: { ...load, days: 0, advice: null } })?.peakUsd, 0);
  assert.equal(sellerLoad({ ...offer, whole: true }), null);
  assert.equal(sellerLoad({ ...offer, load: null }), null);
});

test("a missing average differs from zero and only paid buyers get an idle reminder", () => {
  const usage = { days: 0, avgPicos: "0", idleDays: 0 };
  const buyer = { kind: "paid" as const, usedTodayPicos: "1250000000000", usage };
  assert.deepEqual(buyerUsage(buyer), { average: "—", today: "$1.25", idleDays: 0 });
  for (const days of [2, 3, 7]) {
    const idle = { ...buyer, usage: { ...usage, days, idleDays: days } };
    assert.deepEqual(buyerUsage(idle), { average: "$0", today: "$1.25", idleDays: days < 3 ? 0 : days });
    assert.equal(buyerUsage({ ...idle, kind: "trial" }).idleDays, 0);
  }
  assert.equal(usageText("1"), "<$0.01");
  assert.equal(usageText(null), "$0");
  assert.equal(usageText("1234600000000000"), "$1,234.60");
});

test("pay-as-you-go accepts whole dollars up to the Token key ceiling", () => {
  for (const amount of [1, 5, 10, 20, 37, 10_000_000]) assert.equal(overflowLimit(String(amount)), amount);
  for (const value of ["", "0", "-1", "5.1", "1e2", "10000001"]) assert.equal(overflowLimit(value), null);
});

test("outage consent defaults only on creation and the card reflects the one shared limit", () => {
  const old = { revision: 1, limitUsd: 3 };
  assert.equal(outageDefault({ revision: 0, outage: false }), true);
  assert.equal(outageDefault(old), false);
  const s = { kind: "paid", status: "active", outageReason: "offline", overflow: old } as Subscription;
  assert.equal(outageContinuation(s, null), "prompt");
  s.outage = true;
  assert.equal(outageContinuation(s, null), "off");
  assert.equal(outageContinuation({ ...s, overflow: { revision: 0 } }, null), "off");
  // Today's quota is gone, so the buyer is paying as they go anyway.
  assert.equal(outageContinuation({ ...s, currentDailyUsd: 20, usedTodayPicos: "20000000000000" }, null), "running");
  s.overflow = { ...old, outage: true };
  assert.equal(outageContinuation(s, null), "running");
  for (const halt of ["balance", "limit", "unsold"] as const) assert.equal(outageContinuation(s, halt), halt);
  assert.equal(outageContinuation({ ...s, outageReason: "account" }, null), "prompt");
  assert.equal(outageContinuation({ ...s, whole: true }, null), undefined);
  assert.equal(outageContinuation({ ...s, kind: "trial" }, null), undefined);
});

test("official limits require a separate opt-in and only the server flag selects the card", () => {
  const old = { revision: 2, limitUsd: 5, outage: true };
  assert.equal(outageDefault({ revision: 0, account: false }, "account"), true);
  assert.equal(outageDefault(old, "account"), false);
  assert.equal(outageDefault({ ...old, account: true }, "account"), true);
  const s = { kind: "paid", status: "active", outage: true, outageReason: "quota", overflow: old } as Subscription;
  assert.equal(continuationReason(s), undefined);
  assert.equal(outageContinuation(s, null), "prompt");
  s.overflow = { revision: 0, accountLimited: true };
  assert.equal(continuationReason(s), "account");
  assert.equal(outageContinuation(s, null), "off");
  s.overflow = { ...old, accountLimited: true };
  s.outageReason = "offline";
  assert.equal(outageContinuation(s, "balance"), "off");
  s.overflow.account = true;
  assert.equal(outageContinuation(s, null), "running");
  for (const reason of ["balance", "limit", "unsold"] as const) assert.equal(outageContinuation(s, reason), reason);
  s.overflow = { ...old, outage: false, accountLimited: true };
  assert.deepEqual(enableContinuation(s), { account: true, outage: false });
  s.overflow.accountLimited = false;
  assert.deepEqual(enableContinuation(s), { account: false, outage: true });
  s.outage = false;
  assert.equal(outageContinuation(s, null), "prompt");
  assert.deepEqual(enableContinuation(s), { account: true, outage: true });
  s.overflow = { ...old, ...enableContinuation(s) };
  assert.equal(outageContinuation(s, null), undefined);
});

test("a Token pause takes precedence over every spending halt only with a configured limit", () => {
  const setting = { revision: 1, limitUsd: 5, exhausted: true, outOfBalance: true };
  for (const pause of ["market_closed", "buyer_paused"] as const) {
    assert.equal(overflowHalt(null, ["m"], ["m"], pause), null);
    assert.equal(overflowHalt({ revision: 0 }, ["m"], ["m"], pause), null);
    assert.equal(overflowHalt(setting, ["m"], ["m"], pause), pause);
  }
  assert.equal(overflowHalt(setting, ["m"], ["m"], null), "limit");
});

test("the card never says it is paying when the next request would be refused", () => {
  const offer = (model: string, over = {}) => ({ model, price: {}, available: 1, busy: 0, ...over });
  const on = { revision: 1, limitUsd: 5 };
  assert.deepEqual(unsoldModels(["a", "b"], undefined), []);
  assert.deepEqual(unsoldModels(["a", "b", "c"], [offer("a"), offer("b", { available: 0 }), offer("c", { available: 0, busy: 1 })]), ["b"]);
  assert.deepEqual(unsoldModels(["a"], [offer("a", { price: null })]), ["a"]);
  const priced = [{ ...offer("a"), coefficientPpm: 200_000 }, { ...offer("a"), coefficientPpm: 100_000 }, { ...offer("a", { available: 0 }), coefficientPpm: 1 }];
  assert.deepEqual(overflowPrices(["a", "b"], priced), [{ model: "a", ppm: 100_000 }]);
  assert.equal(overflowHalt({ revision: 0, outOfBalance: true }, ["a"], ["a"]), null);
  assert.equal(overflowHalt(on, ["a", "b"], ["b"]), null);
  assert.equal(overflowHalt(on, [], []), null);
  assert.equal(overflowHalt(on, ["b"], ["b"]), "unsold");
  assert.equal(overflowHalt({ ...on, outOfBalance: true }, ["b"], ["b"]), "balance");
  assert.equal(overflowHalt({ ...on, exhausted: true, outOfBalance: true }, ["b"], []), "limit");
});

test("daily quota thresholds are exact integers", () => {
  const quota = 30n * 1_000_000_000_000n;
  assert.equal(dailyQuotaState(((quota * 4n) / 5n - 1n).toString(), 30), "normal");
  assert.equal(dailyQuotaState(((quota * 4n) / 5n).toString(), 30), "low");
  assert.equal(dailyQuotaState((quota - 1n).toString(), 30), "low");
  assert.equal(dailyQuotaState(quota.toString(), 30), "exhausted");
  assert.equal(dailyQuotaState((quota + 1n).toString(), 30), "exhausted");
  assert.equal(dailyQuotaState(quota.toString(), 0), "normal");
  assert.equal(dailyQuotaState("not-a-number", 30), "normal");
});

test("urgent notices take priority and a fit link uses only today's suggestion", () => {
  const s = { currentDailyUsd: 30, nextDailyUsd: 30, status: "active",
    fit: { days: 7, peakPicos: "12000000000000", unused: false, dailyUsd: 15, savingUnits: "194400000" },
    expansion: { availableDailyUsd: 30, rateMilli: 50, days: 10 } } as Subscription;
  assert.equal(cardFit(s, "normal"), s.fit);
  assert.equal(adjustPrefill(s, "normal", "fit"), 15);
  assert.equal(adjustPrefill(s, "low", "1"), 60);
  assert.equal(adjustPrefill(s, "exhausted", "fit"), undefined);
  for (const change of [{ outage: true }, { pending: {} }, { exit: { allowed: true } },
    { renewal: { needsConfirmation: true } }, { renewal: { shortfallUnits: "1" } }, { nextDailyUsd: 0 }]) {
    assert.equal(cardFit({ ...s, ...change } as Subscription, "normal"), null);
  }
  assert.equal(adjustPrefill({ ...s, fit: null }, "normal", "fit"), undefined);
  const unused = { ...s, fit: { days: 7, peakPicos: "0", unused: true as const } };
  assert.equal(adjustPrefill(unused, "normal", "fit"), undefined);
});

test("dismissal is scoped to one subscription period and short days compare exact picos", () => {
  const s = { id: "a", periodSeq: 1 };
  const hidden = new Set([fitKey(s)]);
  assert.ok(hidden.has(fitKey({ ...s })));
  assert.ok(!hidden.has(fitKey({ ...s, periodSeq: 2 })));
  assert.ok(!hidden.has(fitKey({ ...s, id: "b" })));
  const recent = { days: 7, peakPicos: "20000000000000", usedPicos: ["15000000000000", "15000000000001", "20000000000000"] };
  assert.equal(shortDays(recent, 15), 2);
  assert.equal(shortDays(recent, 20), 0);
  assert.equal(shortDays(recent, 0), 0);
  assert.equal(shortDays(null, 15), 0);
});

test("expansion needs a sellable remainder day and suggests doubling within it", () => {
  const sub = (over: Partial<Subscription>) => ({ currentDailyUsd: 30, expansion: null, ...over }) as Subscription;
  assert.equal(canExpand(sub({})), false);
  assert.equal(canExpand(sub({ expansion: { availableDailyUsd: 4, rateMilli: 50, days: 10 } })), false);
  assert.equal(canExpand(sub({ expansion: { availableDailyUsd: 5, rateMilli: 50, days: 0 } })), false);
  assert.equal(canExpand(sub({ expansion: { availableDailyUsd: 5, rateMilli: 50, days: 1 } })), true);
  assert.equal(suggestedDailyUsd(sub({ expansion: { availableDailyUsd: 40, rateMilli: 50, days: 10 } })), 60);
  assert.equal(suggestedDailyUsd(sub({ expansion: { availableDailyUsd: 10, rateMilli: 50, days: 10 } })), 40);
  assert.equal(suggestedDailyUsd(sub({})), 30);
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
  assert.deepEqual(ids("uptime"), ["good", "cheap", "dear"]);
  assert.deepEqual(ids("left"), ["cheap", "good", "dear"]);
  const lowest = (items: Item[]) => cheapest(items).map((o) => o.id);
  assert.deepEqual(lowest([cheap, dear, good]), ["good"]);
  assert.deepEqual(lowest([cheap]), ["cheap"]);
  assert.deepEqual(lowest([]), []);
});

test("uptime puts a full day before shorter observations and missing data last", () => {
  const offers = [
    item({ id: "new", uptimeMilli: null, watchedMs: 0, rateMilli: 10 }),
    item({ id: "short", uptimeMilli: 999, watchedMs: DAY - 1, rateMilli: 20 }),
    item({ id: "day", uptimeMilli: 683, watchedMs: DAY, steady: false }),
    item({ id: "perfect", uptimeMilli: 1000, watchedMs: HOUR, rateMilli: 50 }),
    item({ id: "week", uptimeMilli: 980, watchedMs: 7 * DAY, rateMilli: 50 }),
    item({ id: "legacy", uptimeMilli: 980, rateMilli: 30 }),
  ];
  assert.deepEqual(sorted(offers, "uptime").map(o => o.id), ["legacy", "week", "day", "perfect", "short", "new"]);
  assert.deepEqual(sorted(offers, "price").map(o => o.id), ["new", "short", "legacy", "perfect", "week", "day"]);
  const tied = [item({ id: "new", uptimeMilli: null }), item({ id: "known", uptimeMilli: 950, watchedMs: HOUR })];
  assert.deepEqual(sorted(tied, "price").map(o => o.id), ["known", "new"]);
});

test("a usage finding compares by actual price and never sets the lowest one", () => {
  const cheap = item({ id: "cheap", rateMilli: 22, burnMilli: 3000 });
  const fair = item({ id: "fair", rateMilli: 50 });
  const down = item({ id: "down", rateMilli: 10, steady: false });
  const ids = (items: Item[]) => items.map((o) => o.id);
  assert.deepEqual(ids(sorted([cheap, down, fair], "price")), ["fair", "cheap", "down"]);
  assert.deepEqual(ids(sorted([{ ...cheap, burnMilli: null }, fair], "price")), ["cheap", "fair"]);
  assert.deepEqual(ids(sorted([cheap, fair], "uptime")), ["fair", "cheap"]);
  // Still cheaper than the other one: it leads the list, without the tag.
  const less = item({ id: "less", rateMilli: 22, burnMilli: 1500 });
  assert.deepEqual(ids(sorted([fair, less], "price")), ["less", "fair"]);
  assert.deepEqual(ids(cheapest([fair, less, cheap, down])), ["fair"]);
  assert.deepEqual(ids(cheapest([less, down])), ["down"]);
  assert.deepEqual(ids(cheapest([cheap, less])), ["less"]);
  // Switching goes there only when nothing else is left.
  const from = { offerId: "x", appType: "codex", providerType: "codex_oauth", providerIdentity: null, whole: false } as Subscription;
  assert.deepEqual(ids(replacements([less, fair], from, 60)), ["fair"]);
  assert.deepEqual(ids(replacements([cheap, less], from, 60)), ["less", "cheap"]);
});

test("first token sort puts missing timings last without affecting the default order", () => {
  const speed = { model: "a", firstMsP50: 1200, tokensPerSecP50: null, samples: 20, successMilli: 950, slow: false };
  const offers = [
    item({ id: "new", rateMilli: 10, speed: null }),
    item({ id: "no timing", rateMilli: 20, speed: { ...speed, firstMsP50: null } }),
    item({ id: "slow", rateMilli: 30, speed }),
    item({ id: "fast", rateMilli: 40, speed: { ...speed, model: "b", firstMsP50: 500 } }),
  ];
  assert.deepEqual(sorted(offers, "first").map((o) => o.id), ["fast", "slow", "new", "no timing"]);
  assert.deepEqual(sorted(offers, "price").map((o) => o.id), ["new", "no timing", "slow", "fast"]);
});

test("plans read the same however a provider spells them", () => {
  const identity = { schemaVersion: 1, category: "openai", displayName: "ChatGPT OAuth", catalogVersion: "1" } as const;
  const name = (subscriptionLevel: string | null, providerIdentity: Item["providerIdentity"] = identity) =>
    planName({ subscriptionLevel, providerIdentity, providerType: "codex_oauth" }, (zh) => zh);
  assert.equal(name("ChatGPT Pro 20x"), "ChatGPT Pro 20x");
  assert.equal(name("claude_max_20x"), "Claude Max 20x");
  assert.equal(name("plus"), "ChatGPT Plus");
  assert.equal(name("Pro 20x"), "ChatGPT Pro 20x");
  assert.equal(name("SuperGrok Heavy", { ...identity, category: "xai" }), "SuperGrok Heavy");
  assert.equal(name(null), "ChatGPT OAuth");
  assert.equal(name(null, null), "codex_oauth");
});

test("a custom source is named as one, never by what the seller typed", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  const identity = { schemaVersion: 1, category: "custom", displayName: "Newbie Pro", catalogVersion: "1" } as const;
  const offered = { providerIdentity: identity, subscriptionLevel: "ChatGPT Pro", providerType: "codex", fixedModel: null };
  const source = { custom: true, name: "Newbie", verification: null } as const;
  assert.equal(planName({ ...offered, source }, zh), "自定义来源");
  assert.equal(planName({ ...offered, source }, en), "Custom source");
  assert.equal(planName({ ...offered, source, fixedModel: "gpt-6.1-terra" }, zh), "自定义来源 · GPT-6.1 Terra");
  assert.equal(planName({ ...offered, source, fixedModel: "gpt-6.1-terra" }, en), "Custom source · GPT-6.1 Terra");
  // An older Router says nothing about the source.
  assert.equal(planName(offered, zh), "ChatGPT Pro");
  assert.equal(planName({ ...offered, source: null, subscriptionLevel: null }, zh), "Newbie Pro");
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
});

test("the minimum includes the purchase and uses the physical Share limit before the buyer cap", () => {
  assert.deepEqual(parallelRange(item({ shareParallel: 12 }), 60), { max: 7, min: 3 });
  assert.deepEqual(parallelRange(item({ shareParallel: 6 }), 15), { max: 4, min: 1 });
  assert.deepEqual(parallelRange(item({ shareParallel: 12, soldParts: [] }), 30), { max: 5, min: 5 });
  assert.deepEqual(parallelRange(item({ shareParallel: -1 }), 120), { max: 10, min: 10 });
});

test("daily downtime starts with the earliest applied lot covering that day", () => {
  const outages = [{ startedMs: DAY - HOUR, endedMs: DAY + HOUR, reason: "" }, { startedMs: DAY + 5 * HOUR, endedMs: null, reason: "" }];
  const now = DAY + 7 * HOUR;
  const base = { firstDay: 0, days: 1, appliedMs: 0 };
  const renewal = { firstDay: 1, days: 30, appliedMs: DAY + HOUR / 2 };
  const expansion = { ...renewal, appliedMs: DAY + 6 * HOUR };
  assert.equal(downOn(outages, [base], 0, now), HOUR);
  assert.equal(downOn(outages, [{ ...base, days: 2 }], 1, now), 3 * HOUR);
  assert.equal(downOn(outages, [base, { ...renewal, appliedMs: null }], 1, now), 0);
  assert.equal(downOn(outages, [base, renewal], 1, now), 2.5 * HOUR);
  assert.equal(downOn(outages, [expansion, renewal], 1, now), 2.5 * HOUR);
});

test("an official subscription is not sent to a custom source", () => {
  const source = { custom: true, name: null, verification: null } as const;
  const from = { offerId: "a", appType: "codex", providerType: "codex_oauth", providerIdentity: null, whole: false } as Subscription;
  const items = [item({ id: "custom", rateMilli: 10, source }), item({ id: "official", rateMilli: 90 })];
  assert.deepEqual(replacements(items, from, 30).map((o) => o.id), ["official"]);
  assert.equal(nearestReplacement([items[0]], from, 30), undefined);
  assert.deepEqual(replacements(items, { ...from, source }, 30).map((o) => o.id).sort(), ["custom", "official"]);
});

test("a replacement works with the same agent and is the same product if possible", () => {
  const from = { offerId: "a", appType: "codex", providerType: "codex_oauth", providerIdentity: null, whole: false } as Subscription;
  const items = [
    item(),
    item({ id: "other-product", providerType: "grok", rateMilli: 10 }),
    item({ id: "flaky", rateMilli: 20, steady: false }),
    item({ id: "good", rateMilli: 60 }),
    item({ id: "other-agent", appType: "claude" }),
    item({ id: "mine", own: true }),
    item({ id: "held", subscriptionId: "s" }),
    item({ id: "all-of-it", whole: true, availableDailyUsd: 10, minDailyUsd: 10, soldParts: [] }),
    item({ id: "small", availableDailyUsd: 30 }),
    item({ id: "down", blockedReason: "outage" }),
  ];
  assert.deepEqual(replacements(items, from, 60).map((found) => found.id), ["good", "flaky", "other-product"]);
  assert.deepEqual(replacements(items, from, 200), []);
  assert.equal(nearestReplacement(items, from, 200), 120);
  assert.equal(nearestReplacement([item()], from, 200), undefined);
});

const pool = (over: Partial<Pool> = {}) =>
  ({ id: "g", status: "open", own: false, member: null, soldParts: [30], maxBuyers: 10, minDailyUsd: 30, availableDailyUsd: 270, ...over }) as Pool;
const held = { dailyUsd: 30, amountUnits: "1", status: "held" as const, subscriptionId: null };

test("a group shows up once, where it matters most to the viewer", () => {
  const ids = (list: Pool[]) => list.map((entry) => entry.id).join();
  const found = poolSections([
    pool({ id: "deliver", own: true, status: "reached" }),
    pool({ id: "own", own: true }),
    pool({ id: "in", member: held }),
    pool({ id: "waiting", member: held, status: "reached" }),
    pool({ id: "left", member: { ...held, status: "released" } }),
    pool({ id: "free" }),
    pool({ id: "done", status: "bound", own: true }),
    pool({ id: "gone", status: "failed" }),
  ]);
  assert.deepEqual(
    [ids(found.urgent), ids(found.mine), ids(found.open), ids(found.past)],
    ["deliver", "own,in,waiting", "left,free", "done,gone"],
  );
});

test("a group is full by buyers or by quota, and its minimum keeps the target in reach", () => {
  assert.equal(poolFull(pool()), null);
  assert.equal(poolFull(pool({ soldParts: Array(10).fill(15) })), "buyers_full");
  assert.equal(poolFull(pool({ availableDailyUsd: 0 })), "sold_out");
  assert.deepEqual([poolMinimum(150, 10), poolMinimum(155, 10), poolMinimum(300, 10)], [15, 20, 30]);
});

test("time left counts days once there are two", () => {
  const zh = (text: string) => text;
  assert.deepEqual([remaining(47 * HOUR, zh), remaining(51 * HOUR, zh), remaining(3 * DAY, zh)], ["47 小时", "2 天 3 小时", "3 天"]);
});

test("a whole Share has one price, stored by the day", () => {
  assert.deepEqual([rateOfMonth("45"), rateOfMonth("300"), rateOfMonth("0.3"), rateOfMonth("0.29")], [150, 1000, 1, 1]);
  assert.deepEqual([rateOfMonth("300.01"), rateOfMonth("0.1"), rateOfMonth(""), rateOfMonth("1.234")], [null, null, null, null]);
  assert.equal(monthPrice(150), 45);
  assert.equal(money(cost(WHOLE, 150)), "$45.00");
  // $1.50 a day for about $300 of usage is half a percent of the price.
  assert.equal(valueRate(150, { dailyUsd: 300, windowDays: 7, usedMilli: 500, observedMs: 0 }), 5);
  const whole = item({ whole: true, totalDailyUsd: 10, availableDailyUsd: 10, soldParts: [], minDailyUsd: 10, maxBuyers: 1 });
  assert.equal(refusal(whole, WHOLE), null);
  assert.equal(refusal({ ...whole, soldParts: [10], availableDailyUsd: 0 }, WHOLE), "buyers_full");
  const from = { offerId: "x", appType: "codex", providerType: "codex_oauth", providerIdentity: null, whole: true } as Subscription;
  assert.deepEqual(replacements([whole, item({ id: "parts" })], from, WHOLE).map((found) => found.id), ["a"]);
});

test("the limit that opens last is the one to name", () => {
  const week = { name: "seven_day", usedMilli: 990, resetsAtMs: 5 * DAY };
  const hours = { name: "five_hour", usedMilli: 1000, resetsAtMs: DAY };
  assert.equal(usedUp([hours, week], 0), week);
  assert.equal(usedUp([hours], 2 * DAY), undefined);
  assert.equal(usedUp([{ ...week, usedMilli: 900 }], 0), undefined);
});

test("provider filter keeps every family clickable through a total stockout", () => {
  // The four majors always show in fixed order, even with nothing listed.
  assert.deepEqual(filterFamilies([], []), [...MAJOR_FAMILIES]);
  // Other families with listings follow in catalog order; a pinned family
  // without listings trails them.
  assert.deepEqual(
    filterFamilies(["azure", "anthropic", "custom"], ["gone"]),
    ["anthropic", "openai", "google", "xai", "azure", "custom", "gone"],
  );
  // A pinned family that has listings is not duplicated at the end.
  assert.deepEqual(
    filterFamilies(["azure"], ["azure"]),
    ["anthropic", "openai", "google", "xai", "azure"],
  );
  // A pinned major is already in the fixed head.
  assert.deepEqual(filterFamilies([], ["anthropic"]), [...MAJOR_FAMILIES]);
});

test("the selected family survives exactly the stockouts the spec cares about", () => {
  const empty: string[] = [];
  // A total stockout: linked and clicked families keep their empty shelf,
  // so the empty state can offer the alert.
  assert.equal(selectedFamily({ value: "anthropic", pinned: true }, empty), "anthropic");
  // An unknown linked family is kept too: it shows in the trailing part of
  // the filter and stays selected.
  assert.equal(selectedFamily({ value: "never-heard-of", pinned: true }, empty), "never-heard-of");
  assert.ok(filterFamilies([], ["never-heard-of"]).includes("never-heard-of"));
  // A merely remembered choice falls back to everything when its shelf is
  // empty — the returning visitor must not open on a bare page.
  assert.equal(selectedFamily({ value: "anthropic", pinned: false }, empty), "");
  // The same remembered choice is honored while anything is listed.
  assert.equal(selectedFamily({ value: "anthropic", pinned: false }, ["anthropic"]), "anthropic");
  // Whole/quota switching: the key sets differ, and a clicked family keeps
  // its place in both even when only one side has listings.
  const quotaKeys = ["anthropic"];
  const wholeKeys: string[] = [];
  assert.equal(selectedFamily({ value: "anthropic", pinned: true }, quotaKeys), "anthropic");
  assert.equal(selectedFamily({ value: "anthropic", pinned: true }, wholeKeys), "anthropic");
  assert.equal(selectedFamily({ value: "anthropic", pinned: false }, quotaKeys), "anthropic");
  assert.equal(selectedFamily({ value: "anthropic", pinned: false }, wholeKeys), "");
  // No choice at all is no filter.
  assert.equal(selectedFamily({ value: "", pinned: true }, quotaKeys), "");
});

test("a sent group comes before all sections only once, with a notice for expired and unknown links", () => {
  const other = pool({ id: "other", status: "reached", own: true });
  for (const group of [pool(), pool({ member: held }), pool({ own: true }), pool({ own: true, status: "reached" })]) {
    const { linked, urgent, mine, open, past, gone } = poolSections([other, group], group.id);
    assert.deepEqual([...linked, ...urgent, ...mine, ...open, ...past], [group, other]);
    assert.equal(gone, false);
  }
  assert.equal(poolSections([other]).gone, false);
  assert.equal(poolSections([other], "unknown").gone, true);
  for (const status of ["failed", "bound"] as const)
    assert.equal(poolSections([pool({ status })], "g").gone, true);
});

const zh = (zh: string) => zh;
const en = (_: string, en: string) => en;

test("the invite quotes the displayed amount, deadline and missing quota or room", () => {
  const open = pool({ subscriptionLevel: "SuperGrok", rateMilli: 50, totalDailyUsd: 300, targetDailyUsd: 90 });
  const reached = { ...open, status: "reached" as const, availableDailyUsd: 210 };
  const invite = poolShare(open, 30, "12月28日 03:20", zh);
  assert.equal(invite.href, "/share-market/?view=pools&pool=g");
  assert.equal(invite.text, "SuperGrok 拼团，0.5 折：每天 $30 额度，30 天 $45.00。\n还差 $60/天 成团，12月28日 03:20 前。没成团全额退。");
  assert.equal(poolShare(open, 30, "Dec 28 03:20", en).text,
    "SuperGrok group, 95% off. $30 a day for 30 days: $45.00.\nNeeds $60 a day more by Dec 28 03:20. Nothing is charged if it fails.");
  assert.match(poolShare(reached, 60, "12月29日 03:20", zh).text, /每天 \$60 额度，30 天 \$90.00。\n已成团，还能加入 \$210\/天/);
  assert.match(poolShare(reached, 60, "Dec 29 03:20", en).text, /\$90.00.\nTarget met. \$210 a day left. Delivery due by Dec 29 03:20/);
});

test("a shop link keeps the amount, even if the offer moves to the unavailable list", () => {
  const listing = item({ subscriptionLevel: "ChatGPT Pro 20x", rateMilli: 22 });
  assert.equal(offerShare(listing, 30, zh).text, "ChatGPT Pro 20x，每天 $30 额度，30 天 $19.80（0.22 折）");
  const shared = offerShare(listing, 60, en);
  assert.equal(shared.text, "ChatGPT Pro 20x, $60 a day for 30 days: $39.60 (97.8% off)");
  const params = new URL(shared.href, "https://router.test").searchParams;
  const changed = { ...listing, availableDailyUsd: 45 };
  const target = marketTarget(params, [changed]);
  assert.equal(target.dailyUsd, 60);
  assert.equal(target.linked, changed);
  assert.equal(refusal(changed, target.dailyUsd!), "not_enough");
  assert.equal(target.gone, false);
  assert.equal(marketTarget(params).gone, false);
  assert.equal(marketTarget(params, []).gone, true);
  const whole = { ...listing, whole: true, rateMilli: 100 };
  assert.equal(offerShare(whole, 60, zh).text, "ChatGPT Pro 20x 整租，30 天 $30.00");
  assert.equal(offerShare(whole, 60, en).text, "ChatGPT Pro 20x, whole Share for 30 days: $30.00");
  assert.equal(offerShare(whole, 60, en).href, "/share-market/?offer=a&dailyUsd=10&whole=1");
  assert.equal(marketTarget(offerParams(whole, 60), [whole]).linked, whole);
});

test("the edit dialog counts only renewals still affected by a price cut", () => {
  const active = { kind: "paid", status: "active", currentDailyUsd: 100, nextDailyUsd: 60, lockedRateMilli: 50,
    renewal: { priced: false, declined: false, confirmed: false } } as Subscription;
  const subscriptions = [active, { ...active, nextDailyUsd: 0 }, { ...active, lockedRateMilli: 30 },
    { ...active, renewal: { ...active.renewal!, declined: true } }, { ...active, renewal: { ...active.renewal!, priced: true } },
    { ...active, kind: "trial" }, { ...active, status: "closing" }, { ...active, status: "renewing" }] as Subscription[];
  const offer = { whole: false, rateMilli: 50, commissionBps: 1000, subscriptions };
  assert.deepEqual(renewalLoss(offer, 40), { count: 1, loss: 139_968_000n });
  assert.deepEqual(renewalLoss({ ...offer, subscriptions: [active, active] }, 40), { count: 2, loss: 279_936_000n });
  for (const rate of [null, 50, 60]) assert.equal(renewalLoss(offer, rate), undefined);
  assert.equal(renewalLoss({ ...offer, whole: true }, 40), undefined);
  assert.equal(renewalLoss({ ...offer, subscriptions: [] }, 40), undefined);
});

test("seller lists open offers and closed offers still in use, outages first", () => {
  const active = { status: "active", buyers: 0, outage: false } as const;
  const paused = { ...active, status: "paused" } as const;
  const closed = { ...active, status: "closed" } as const;
  const inUse = { ...closed, buyers: 2 };
  const down = { ...active, outage: true };
  const rows = [active, closed, paused, down, inUse];
  assert.deepEqual(listedOffers(rows), [down, active, paused, inUse]);
  assert.equal(rows[0], active);
});

test("the six daily listing labels agree with the selling page in both languages", () => {
  const base = { status: "active", buyers: 0, outage: false, whole: false } as const;
  const rows = [
    { ...base, outage: true }, base, { ...base, status: "paused" }, { ...base, whole: true },
    { ...base, whole: true, buyers: 1 }, { ...base, status: "closed", buyers: 2 },
  ] as const;
  assert.deepEqual(rows.map(o => offerStatus(o, zh).label), ["中断中", "在售", "已暂停", "整租待租", "已整租出去", "已下架，还有买家"]);
  assert.deepEqual(rows.map(o => offerStatus(o, en).label), ["Down", "On sale", "Paused", "For rent", "Rented", "Closed, still used"]);
  assert.equal(offerStatus(rows[5], zh, true).label, "已下架");
  assert.equal(offerStatus({ ...rows[2], outage: true }, en).label, "Paused");
});

test("whole-share amounts stay private, only unfinished paid buyers are shown", () => {
  const paid = { kind: "paid", status: "active", currentDailyUsd: WHOLE, nextDailyUsd: WHOLE } as Subscription;
  const closing = { ...paid, status: "closing" as const };
  assert.deepEqual(paidBuyers([paid, { ...paid, kind: "trial" }, { ...paid, status: "ended" }, closing]), [paid, closing]);
  assert.equal(quotaSize(false, 180, zh), "$180/天");
  assert.equal(quotaSize(true, WHOLE, zh), "整租");
  assert.equal(currentQuota(paid, true, en, String), "Whole");
  assert.equal(nextQuota(paid, true, zh).text, "整租");
  assert.equal(nextQuota(closing, true, zh).text, "不续订");
  assert.equal(nextQuota({ ...paid, nextDailyUsd: 0 }, false, zh).text, "不续订");
});

test("only the explicit account-unavailable flag enables the seller account continuation", () => {
  const overflow = { revision: 2, limitUsd: 5, outage: false, account: true, accountUnavailable: true };
  const s = { kind: "paid", status: "active", outage: true, outageReason: "account", overflow } as Subscription;
  assert.equal(continuationReason(s), "account");
  assert.equal(outageContinuation(s, null), "running");
  for (const reason of ["limit", "balance", "unsold"] as const) assert.equal(outageContinuation(s, reason), reason);
  s.overflow = { ...overflow, account: false };
  assert.equal(outageContinuation(s, null), "off");
  assert.deepEqual(enableContinuation(s), { account: true, outage: false });
  // requests_failing after a 5xx and model_unavailable both have this public reason.
  s.overflow = { ...overflow, outage: true, accountUnavailable: false };
  assert.equal(continuationReason(s), undefined);
  assert.equal(coversOutage(s), false);
  assert.equal(outageContinuation(s, null), undefined);
});

const hourly = [
  { model: "gemini-pro", usdPerHour: 4 },
  { model: "claude-opus-5-6", usdPerHour: 18 },
  { model: "gpt-6.3-astra", usdPerHour: 27 },
  { model: "gpt-mini", usdPerHour: 1 },
  { model: "gpt-slow", usdPerHour: 2.5 },
];
const chinese = (zh: string) => zh;
const english = (_: string, en: string) => en;

test("only the first three matching models on the selected shelf get hours", () => {
  const claude = item({ models: ["anthropic/claude-opus-5-6"] });
  const gpt = item({ hourlyModels: ["gpt-6.3-astra", "gpt-mini", "gpt-slow"] });
  const shelf = [gpt, claude, item({ own: true, models: ["gemini-pro"] })];
  assert.deepEqual(hoursFor(hourly, shelf, 30, chinese), ["Claude Opus 5.6 1.7 小时", "GPT-6.3 Astra 1.1 小时", "gpt-mini 全天"]);
  assert.deepEqual(hoursFor(hourly, [claude], 60, english), ["Claude Opus 5.6 3.3 h"]);
  assert.deepEqual(hoursFor(hourly, [gpt], 30, english), ["GPT-6.3 Astra 1.1 h", "gpt-mini all day", "gpt-slow 12 h"]);
  assert.deepEqual(hoursFor(hourly, [item({ ...gpt, fixedModel: "openai/gpt-6.3-astra" })], 270, english), ["GPT-6.3 Astra 10.0 h"]);
  assert.deepEqual(hoursFor(hourly, [item({ ...gpt, fixedModel: "gpt-mini" })], 24, chinese), ["gpt-mini 24 小时"]);
  assert.deepEqual(hoursFor(undefined, shelf, 30, chinese), []);
  assert.deepEqual(hoursFor(hourly, [{ ...claude, hourlyModels: [] }], 30, english), []);
  assert.deepEqual(hoursFor(hourly, [{ ...gpt, whole: true }, { ...claude, subscriptionId: "mine" }], 30, chinese), []);
  assert.deepEqual(hoursFor(hourly, [item({ models: ["other"] })], 30, english), []);
});

const usual = { loading: false, data: { usedPicos: ["30000000000000", "30000000000001", "73000000000000"], dailyUsd: 75 } };

test("shop guidance compares exact days without changing the selected amount", () => {
  const shelf = [item()];
  for (const missing of [undefined, { usedPicos: [], dailyUsd: null }, { ...usual.data, usedPicos: usual.data.usedPicos.slice(0, 2) }]) {
    const fallback = dayAdvice({ loading: false, data: missing }, 30, chinese, shelf);
    assert.match(fallback.text, /拿不准.*7 天.*立即生效.*剩余天数/);
    assert.equal(fallback.suggested, undefined);
  }
  const small = dayAdvice(usual, 30, chinese, shelf);
  assert.match(small.text, /近 14 天有 3 天.*\$75/);
  assert.equal(small.suggested, 75);
  assert.equal(small.warning, "选 $30 的话，这 3 天里有 2 天会提前用完。");
  assert.doesNotMatch(small.text, /拿不准/);
  assert.match(dayAdvice(usual, 35, english, shelf).warning!, /1 of 3 days/);
  assert.equal(dayAdvice(usual, 75, english, shelf).warning, undefined);
  assert.equal(dayAdvice(usual, 120, chinese, shelf).warning, undefined);
});

test("selecting the suggested quota keeps the usage text and hides the action", () => {
  const shelf = [item()];
  const selected = dayAdvice(usual, 75, chinese, shelf);
  assert.equal(selected.text, dayAdvice(usual, 30, chinese, shelf).text);
  assert.equal(selected.suggested, undefined);
  assert.equal(dayAdvice(usual, 120, english, shelf).suggested, 75);
  assert.equal(dayAdvice(usual, 30, english, [item({ availableDailyUsd: 90 })]).suggested, undefined);
});

test("pending history leaves the shop row blank and checkout waits for usable data", () => {
  const shelf = [item()];
  const options = choices(shelf[0]);
  for (const pending of [{ loading: true }, { ...usual, loading: true }]) {
    assert.deepEqual(dayAdvice(pending, 30, chinese, shelf), { text: "" });
    assert.equal(checkoutAdvice(pending, 30, options, english), null);
  }
  for (const missing of [{ loading: false }, { ...usual, error: "offline" }, { loading: false, data: { usedPicos: ["1"], dailyUsd: null } }]) {
    assert.match(dayAdvice(missing, 30, chinese, shelf).text, /拿不准/);
    assert.equal(checkoutAdvice(missing, 30, options, chinese), null);
  }
  assert.match(dayAdvice(usual, 30, english, shelf).text, /\$75/);
  assert.equal(checkoutAdvice(usual, 30, options, english)?.suggested, 75);
});

test("busy-day guidance uses the largest single purchase even when it does not fit the current quota", () => {
  const heavy = { loading: false, data: { usedPicos: ["30000000000000", "80000000000000", "235000000000000"], dailyUsd: 235 } };
  const unavailable = [
    item({ availableDailyUsd: 300, whole: true }),
    item({ availableDailyUsd: 300, own: true }),
    item({ availableDailyUsd: 300, subscriptionId: "mine" }),
    item({ availableDailyUsd: 300, blockedReason: "share_offline" }),
    item({ availableDailyUsd: 300, blockedReason: "not_for_you" }),
    item({ availableDailyUsd: 300, maxBuyers: 2 }),
    item({ availableDailyUsd: 0 }),
  ];
  const shelf = [...unavailable, item({ availableDailyUsd: 60 }), item({ minDailyUsd: 90, blockedReason: "below_minimum" })];
  const small = dayAdvice(heavy, 30, chinese, shelf);
  assert.match(small.text, /一天约 \$235。现在单份最多能买 \$120。$/);
  assert.equal(small.suggested, 120);
  assert.equal(small.warning, "选 $30 的话，这 3 天里有 2 天会提前用完。");
  assert.equal(dayAdvice(heavy, 30, english, [item({ availableDailyUsd: 235 })]).suggested, 235);
  for (const daily of [120, 180, 235]) {
    const note = dayAdvice(heavy, daily, english, shelf);
    assert.match(note.text, /\$235 a day on busy days\. The most one Share offers right now is \$120\.$/);
    assert.equal(note.suggested, undefined);
  }
  assert.equal(dayAdvice(heavy, 120, chinese, shelf).warning, "选 $120 的话，这 3 天里有 1 天会提前用完。");
  for (const empty of [[], unavailable]) {
    const note = dayAdvice(heavy, 30, chinese, empty);
    assert.equal(note.text, "你近 14 天有 3 天在用，用得多的时候一天约 $235。");
    assert.equal(note.suggested, undefined);
  }
});

test("checkout only offers an exact increase that leaves a sellable remainder", () => {
  const open = item({ fixedModel: "gpt-6.3-astra", models: ["claude-opus-5-6"] });
  assert.deepEqual(hoursFor(hourly, [open], 30, english), ["GPT-6.3 Astra 1.1 h"]);
  assert.deepEqual(hoursFor(hourly, [open], 75, english), ["GPT-6.3 Astra 2.8 h"]);
  assert.deepEqual(checkoutAdvice(usual, 30, choices(open), chinese), {
    warning: "你近 14 天有 2 天用得比这多。", suggested: 75,
  });
  for (const availableDailyUsd of [60, 90]) {
    const note = checkoutAdvice(usual, 30, choices(item({ availableDailyUsd })), english);
    assert.match(note!.warning, /2 of the last 14 days/);
    assert.equal(note!.suggested, undefined);
  }
  assert.equal(checkoutAdvice(undefined, 30, choices(open), english), null);
  assert.equal(checkoutAdvice(usual, 75, choices(open), chinese), null);
  assert.equal(checkoutAdvice({ loading: false, data: { ...usual.data, dailyUsd: 30 } }, 30, choices(open), chinese), null);
  assert.equal(checkoutAdvice({ loading: false, data: { ...usual.data, usedPicos: ["1", "2", "3"] } }, 30, choices(open), chinese), null);
});

test("a platform minimum must not be stated as a measured day", () => {
  const low = { loading: false, data: { usedPicos: ["1", "2", "3"], dailyUsd: 15 } };
  const shelf = [item({ minDailyUsd: 15 })];
  const note = dayAdvice(low, 30, chinese, shelf, 15);
  assert.equal(note.suggested, 15);
  assert.match(note.text, /最低额度/);
  assert.doesNotMatch(note.text, /一天约 \$15/);
  assert.match(dayAdvice(low, 30, english, shelf, 15).text, /minimum/);
});
