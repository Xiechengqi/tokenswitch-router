import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import type { Price, Rates } from "./common";
import {
  allowsOffer, basketOf, discountText, editDiscount, estimate100M as estimate, fallbackPrices, listPriceText, officialPriceText, priceBadge, priceError, rate, scopeTags, sellerPrice,
  type EstimateMix,
} from "./pricing";

const zh = (value: string) => value;
const en = (_: string, value: string) => value;

test("the price drawer and model settings display the recorded prices for seven UTC days", () => {
  const atMs = Date.UTC(2026, 11, 1, 23, 59);
  const change = { atMs, from: { base: "$4 / $20" }, to: { base: "$5 / $30" } };
  assert.equal(officialPriceText(zh, change, atMs), "官方价 12月1日 从 $4 / $20 变成 $5 / $30");
  assert.equal(officialPriceText(en, change, atMs + 1), "List price changed from $4 / $20 to $5 / $30 on Dec 1");
  for (const w of [zh, en]) {
    assert.equal(officialPriceText(w, null, atMs), undefined);
    assert.equal(officialPriceText(w, change, atMs - 1), undefined);
    assert.equal(officialPriceText(w, change, atMs + 7 * 86400000), undefined);
    const cache = { atMs, from: { "long/read": "$3" }, to: { "long/read": "$1.50" } };
    assert.ok(officialPriceText(w, cache, atMs)?.includes(w("长上下文 缓存读取 $3", "long context cache read $3")));
  }
  for (const file of ["model-drawer", "settings"]) {
    const source = readFileSync(new URL(`./${file}.tsx`, import.meta.url), "utf8");
    assert.match(source, /<OfficialPriceLine change=\{.*officialChange\}/);
  }
});

test("settings identifies the unpriced model and preserves other errors", () => {
  const error = Object.assign(new Error("No price"), { code: "market_price_unavailable", details: { model: "astra" } });
  assert.equal(priceError(zh, error), "astra 缺少官方价。请先补价或关闭这个模型。");
  assert.equal(priceError(en, error), "astra has no list price. Add a price or disable the model.");
  assert.equal(priceError(zh, new Error("refresh")), "refresh");
});

test("both input units preserve every digit of a saved price", () => {
  for (const unit of ["折", "%"] as const) {
    for (const ppm of [1, 7, 9, 123_456, 99_999, 100_000, 230_001, 999_999, 1_000_000, 1_250_000, 99_999_999, 100_000_000]) {
      assert.equal(editDiscount(discountText({ ppm }, unit), unit).ppm, ppm);
    }
    assert.equal(editDiscount("  ", unit).ppm, null);
    for (const value of ["0", "-1", "1e-1", "10001", "NaN", "1.2.3", "1。2。3"]) {
      assert.equal(editDiscount(value, unit).ppm, undefined);
    }
  }
  assert.equal(editDiscount("1.", "折").ppm, 100_000);
  assert.equal(editDiscount(" 1 。 5 ", "折").ppm, 150_000);
  assert.equal(editDiscount("15", "%").ppm, 150_000);
  assert.equal(editDiscount("1000.00001", "折").ppm, undefined);
  assert.equal(editDiscount("10000.0001", "%").ppm, undefined);
  assert.equal(editDiscount("1.123456", "折").ppm, undefined);
  assert.equal(editDiscount("1.12345", "%").ppm, undefined);
});

test("switching language converts the display and never reparses valid or invalid drafts", () => {
  const price = editDiscount("1", "折");
  assert.equal(discountText(price, "%"), "10");
  assert.equal(price.ppm, 100_000);
  assert.equal(discountText(editDiscount("10", "%"), "折"), "1");
  const pending = editDiscount("1.", "折");
  assert.equal(discountText(pending, "折"), "1.");
  assert.equal(discountText(pending, "%"), "10");
  // Invalid in its original unit, even though the same text would be valid in the other.
  for (const [text, from, to] of [["1001", "折", "%"], ["0.00001", "%", "折"]] as const) {
    const invalid = editDiscount(text, from);
    assert.equal(discountText(invalid, to), text);
    assert.equal(invalid.unit, from);
    assert.equal(invalid.ppm, undefined);
  }
});

test("daily prices accept only thousandths up to list price", () => {
  assert.equal(discountText(editDiscount("0。01", "折", true), "%"), "0.1");
  assert.equal(editDiscount("100", "%", true).ppm, 1_000_000);
  assert.equal(editDiscount("0.01", "%", true).ppm, undefined);
  assert.equal(editDiscount("10.01", "折", true).ppm, undefined);
});

test("Token and voucher market UI copy uses discounts and prices", () => {
  for (const path of ["./", "../../dashboard/voucher-market/"]) {
    const dir = new URL(path, import.meta.url);
    for (const file of readdirSync(dir).filter((name) => name.endsWith(".tsx"))) {
      assert.doesNotMatch(readFileSync(new URL(file, dir), "utf8"), /倍率/, file);
    }
  }
});

const base = {
  input: "2000000", output: "10000000", cacheRead: "100000", cacheWrite5m: "2500000", cacheWrite1h: "5000000",
};

const long = { ...base, input: "4000000", output: "15000000", cacheRead: "200000" };
const tariff = (standard: Rates, extended?: Rates): Price => ({
  rates: { "standard/base": standard, ...(extended && { "standard/long": extended }) },
  longContextThreshold: extended ? 272_000 : null,
  longContextInclusive: false,
});
test("fallback choices respect scope, group supplier prices and keep priced models without stock", () => {
  const m = { model: "m", supplier: "a", price: tariff(base), coefficientPpm: 100_000, available: 0 };
  const offers = [m, m, { ...m, supplier: "b", coefficientPpm: 500_000 }, { ...m, model: "other" },
    { ...m, model: "missing", price: null }, { ...m, model: "no-base", price: { ...m.price, rates: {} } }];
  assert.deepEqual([...fallbackPrices(offers, null).keys()], ["m", "other"]);
  const scoped = fallbackPrices(offers, { a: ["m"], b: null });
  assert.deepEqual([...scoped], [["m", new Set(["$0.20 / $1.00", "$1.00 / $5.00"])]]);
  assert.deepEqual([...fallbackPrices(offers, { b: null }).get("m")!], ["$1.00 / $5.00"]);
  assert.equal(fallbackPrices(offers, {}).size, 0);
});

const coding = basketOf({ freshInput: 1_700_000, cacheRead: 98_000_000, output: 300_000 });
const estimate100M = (price: Price, ppm: number, mix?: EstimateMix | null) => estimate(price, ppm, mix, coding);
const empty = { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 };
const history = {
  asOfMs: 1_800_000_000_000,
  base: { ...empty, freshInput: 1_000_000, cacheRead: 78_000_000, output: 1_000_000 },
  long: { ...empty, freshInput: 1_000_000, cacheRead: 18_000_000, output: 1_000_000 },
};

test("a cold catalog uses 1.7M fresh input, 98M reads and 0.3M output at current standard rates", () => {
  const sol = tariff({ ...base, cacheWrite5m: null, cacheWrite1h: null }, long);
  assert.deepEqual(estimate100M(sol, 100_000), {
    total: "$1.62", costUsd: 1.62, asOfMs: null, hitRate: "98.29%", outputShare: "0.3%", longShare: "0%",
    items: [
      { tier: "base", field: "freshInput", tokens: 1_700_000, amount: "$0.34", exact: "$0.34" },
      { tier: "base", field: "cacheRead", tokens: 98_000_000, amount: "$0.98", exact: "$0.98" },
      { tier: "base", field: "output", tokens: 300_000, amount: "$0.30", exact: "$0.30" },
    ],
  });
  assert.equal(estimate100M(sol, 300_000, null)?.total, "$4.86");
  const astra = tariff({ ...base, input: "8000000", cacheRead: "400000", output: "40000000" });
  assert.equal(estimate100M(astra, 1_000_000)?.total, "$64.80");
  assert.equal(estimate100M(astra, 100_000)?.total, "$6.48");
  assert.equal(estimate100M(tariff({ ...base, cacheRead: null }), 100_000), null);
});

test("the same seven-day usage is repriced for each supplier and context tier", () => {
  const quote = estimate100M(tariff(base, long), 100_000, history)!;
  assert.equal(quote.total, "$4.24");
  assert.equal(quote.asOfMs, history.asOfMs);
  assert.equal(quote.hitRate, "97.96%");
  assert.equal(quote.outputShare, "2%");
  assert.equal(quote.longShare, "20%");
  assert.deepEqual(quote.items.map((i) => i.amount), ["$0.20", "$0.78", "$1.00", "$0.40", "$0.36", "$1.50"]);
  assert.equal(estimate100M(tariff(base, long), 300_000, history)?.total, "$12.72");
  assert.equal(estimate100M(tariff(base, { ...long, input: "5000000" }), 100_000, history)?.total, "$4.34");
});

test("cache writes are disjoint, with the highest available rate for an unknown duration", () => {
  const mix = { ...history, long: empty, base: {
    ...empty, cacheRead: 94_000_000, cacheWrite5m: 1_000_000, cacheWrite1h: 2_000_000, cacheWriteUnknown: 3_000_000,
  } };
  const quote = estimate100M(tariff(base), 100_000, mix)!;
  assert.equal(quote.total, "$3.69");
  assert.equal(quote.hitRate, "94%");
  assert.deepEqual(quote.items.map((i) => i.amount), ["$0.94", "$0.25", "$1.00", "$1.50"]);
  const allUnknown = { ...mix, base: { ...empty, cacheWriteUnknown: 100_000_000 } };
  for (const cacheWrite1h of [null, "5000000"]) {
    assert.equal(estimate100M(tariff({ ...base, cacheWrite5m: "6500000", cacheWrite1h }), 100_000, allUnknown)?.total, "$65.00");
  }
  assert.equal(estimate100M(tariff({ ...base, cacheWrite5m: null }), 100_000, allUnknown)?.total, "$50.00");
  assert.equal(estimate100M(tariff({ ...base, cacheWrite5m: null }), 100_000, mix)?.asOfMs, null);
});

test("incomplete, unpriceable and invalid usage never produces a partial price", () => {
  const price = tariff(base);
  const fallback = estimate100M(price, 100_000);
  for (const mix of [
    history, // long-context tariff removed
    { ...history, asOfMs: 0 },
    { ...history, long: empty },
    { ...history, base: { ...history.base, output: 1_000_001 } },
    { ...history, base: { ...history.base, output: -1 } },
    { ...history, base: { ...history.base, freshInput: 0.5 } },
  ]) {
    assert.deepEqual(estimate100M(tariff(base, mix === history ? undefined : long), 100_000, mix), fallback);
  }
});

test("estimates round once across tiers and never advertise a sub-cent price as free", () => {
  const flat = (micros: string) => {
    const rates = { ...base, input: micros, cacheRead: micros, output: micros };
    return tariff(rates, rates);
  };
  const uneven = estimate100M(tariff(base), 100_000, {
    ...history, base: { ...empty, freshInput: 1_520_839, cacheRead: 98_479_160, output: 1 }, long: empty,
  })!;
  assert.deepEqual(uneven.items.map((i) => i.amount), ["$0.3042", "$0.9848", "<$0.0001"]);
  assert.equal(uneven.items[0].exact, "$0.3041678");
  assert.equal(uneven.total, "$1.29");
  assert.equal(estimate100M(flat("100499"), 100_000, history)?.total, "$1.00");
  assert.equal(estimate100M(flat("100500"), 100_000, history)?.total, "$1.01");
  assert.equal(estimate100M(flat("1000"), 100_000)?.total, "$0.01");
  assert.equal(estimate100M(flat("999"), 100_000)?.total, "<$0.01");
  assert.equal(estimate100M(flat("9007199254740993"), 100_000_000)?.total, "$90071992547409.93");
});

test("per-million rates retain their full precision, including the seller's net rate", () => {
  assert.equal(rate(base.output, 100_000), "$1.00");
  assert.equal(rate(base.cacheWrite5m, 100_000, 9000), "$0.225");
  assert.equal(rate("1", 1, 1), "$0.0000000000000001");
  assert.equal(rate(base.input, 100_000, 0), "$0.00");
  assert.equal(rate(null, 100_000), "—");
});

test("the price badge and bill distinguish discounts, list price and premiums", () => {
  assert.equal(priceBadge(100_000, zh), "1 折");
  assert.equal(priceBadge(100_000, en), "90% off");
  assert.equal(priceBadge(125_001, zh), "1.25001 折");
  assert.equal(priceBadge(125_001, en), "87.4999% off");
  assert.equal(priceBadge(1_000_000, zh), "原价");
  assert.equal(priceBadge(1_000_000, en), "List price");
  assert.equal(priceBadge(1_250_000, zh), "溢价 25%");
  assert.equal(priceBadge(1_250_000, en), "25% above list");
  assert.equal(listPriceText(100_000, zh), "官方价 1 折");
  assert.equal(listPriceText(100_000, en), "List price, 90% off");
  assert.equal(listPriceText(1_250_000, zh), "官方价溢价 25%");
  assert.equal(listPriceText(1_250_000, en), "25% above list");
});

test("seller proceeds after fees share units in a range and split at list price", () => {
  assert.equal(sellerPrice(100_000, 1000, zh), "0.9 折");
  assert.equal(sellerPrice(100_000, 1000, en), "9% of list");
  assert.equal(sellerPrice(100_000, 1000, zh, 100_000), "0.9 折");
  assert.equal(sellerPrice(100_000, 1000, en, 100_000), "9% of list");
  assert.equal(sellerPrice(100_000, 1000, zh, 200_000), "0.9–1.8 折");
  assert.equal(sellerPrice(100_000, 1000, en, 200_000), "9–18% of list");
  assert.equal(sellerPrice(900_000, 0, zh, 1_250_000), "9 折至溢价 25%");
  assert.equal(sellerPrice(900_000, 0, en, 1_250_000), "90% of list to 25% above list");
  assert.equal(sellerPrice(1_250_000, 2000, zh), "原价");
  assert.equal(sellerPrice(1, 1, en), "0.00009999% of list");
});

const price = { rates: {}, longContextInclusive: false, longContextThreshold: null };
const catalog = { models: [
  { supplier: "b", model: "shared", coefficientPpm: 300_000, price },
  { supplier: "a", model: "unlisted-price", coefficientPpm: 10_000, price: null },
  { supplier: "a", model: "only-a", coefficientPpm: 100_000, price },
  { supplier: "a", model: "shared", coefficientPpm: 100_000, price },
] };

test("a key example never proposes an unpriced, disallowed or over-cap model", () => {
  const callable = (...rules: [scope: Record<string, string[] | null> | null, cap: number | null]) =>
    catalog.models.filter((m) => allowsOffer(m, ...rules)).map((m) => m.model);
  assert.deepEqual(callable(null, 100_000), ["only-a", "shared"]);
  assert.deepEqual(callable({ b: null }, 100_000), []);
  assert.deepEqual(callable({ b: null }, null), ["shared"]);
  assert.deepEqual(callable({ a: ["shared"] }, 100_000), ["shared"]);
});

test("a merged model retains capped and retired suppliers without expanding the key", () => {
  const scope = { a: null, b: ["shared"], old: ["shared"] };
  const tags = new Map(scopeTags(scope, catalog, 100_000));
  assert.equal(tags.size, 2);
  assert.deepEqual(Object.fromEntries(tags.get("model/shared")!.suppliers), {
    a: "listed", b: "capped", old: "retired",
  });
  assert.deepEqual(scope, { a: null, b: ["shared"], old: ["shared"] });
});

test("scope tags distinguish offline, busy, capped and retired suppliers of one model", () => {
  const offer = { model: "m", coefficientPpm: 100_000, available: 0, busy: 0, price, quote: "q" };
  const scope = { a: ["m"], b: ["m"], c: ["m"], d: ["m"], old: ["m"] };
  const models = [
    { ...offer, supplier: "a" },
    { ...offer, supplier: "b", busy: 1 },
    { ...offer, supplier: "c", coefficientPpm: 200_000 },
    { ...offer, supplier: "d", quote: undefined },
  ];
  const states = (open: boolean) =>
    Object.fromEntries(new Map(scopeTags(scope, { open, models }, 100_000)).get("model/m")!.suppliers);
  assert.deepEqual(states(true), { a: "offline", b: "listed", c: "capped", d: "listed", old: "retired" });
  assert.deepEqual(states(false), { a: "listed", b: "listed", c: "capped", d: "listed", old: "retired" });
});

test("all models and multi-API tags only warn if every matching offer is offline", () => {
  const m = { supplier: "a", model: "m", coefficientPpm: 100_000, available: 0, busy: 0, price, quote: "q" };
  const tags = (rows: (typeof m)[]) => {
    const result = new Map(scopeTags({ a: null, b: ["m"] }, { open: true, models: rows }, 100_000));
    return ["supplier/a", "model/m"].map((id) => result.get(id)!.suppliers.get("a"));
  };
  assert.deepEqual(tags([m, { ...m, model: "n" }]), ["offline", "offline"]);
  for (const live of [{ ...m, available: 1 }, { ...m, busy: 1 }]) {
    assert.deepEqual(tags([live, m]), ["listed", "listed"]);
    assert.deepEqual(tags([m, live]), ["listed", "listed"]);
    assert.deepEqual(tags([{ ...live, model: "n" }, m]), ["listed", "offline"]);
  }
  assert.deepEqual(tags([{ ...m, coefficientPpm: 200_000 }]), ["capped", "capped"]);
});
