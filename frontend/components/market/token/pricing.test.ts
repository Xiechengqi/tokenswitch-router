import assert from "node:assert/strict";
import test from "node:test";
import type { Price, Rates } from "./common";
import { allowsOffer, estimate100M, multiple, parseMultiple, priceBadge, rate, scopeTags } from "./pricing";

test("Token Market prices round-trip in integer millionths and reject out-of-range values", () => {
  for (const rate of [1, 9, 100_000, 230_001, 1_000_000, 99_999_999, 100_000_000]) {
    assert.equal(parseMultiple(multiple(rate)), rate);
  }
  for (const value of ["", "0", "-1", "0.0000001", "1e-1", "100.000001", "NaN", "1.2.3"]) {
    assert.equal(parseMultiple(value), undefined);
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
const empty = { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 };
const history = {
  asOfMs: 1_800_000_000_000,
  base: { ...empty, freshInput: 1_000_000, cacheRead: 78_000_000, output: 1_000_000 },
  long: { ...empty, freshInput: 1_000_000, cacheRead: 18_000_000, output: 1_000_000 },
};

test("a cold catalog uses 1.7M fresh input, 98M reads and 0.3M output at current standard rates", () => {
  const sol = tariff({ ...base, cacheWrite5m: null, cacheWrite1h: null }, long);
  assert.deepEqual(estimate100M(sol, 100_000), {
    total: "$1.62", asOfMs: null, hitRate: "98.29%", outputShare: "0.3%", longShare: "0%",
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

test("the price badge distinguishes discounts, list price and premiums without rounding the multiplier", () => {
  const zh = (value: string) => value;
  const en = (_: string, value: string) => value;
  assert.equal(priceBadge(100_000, zh), "1 折");
  assert.equal(priceBadge(100_000, en), "90% off");
  assert.equal(priceBadge(125_001, zh), "1.25001 折");
  assert.equal(priceBadge(125_001, en), "87.4999% off");
  assert.equal(priceBadge(1_000_000, zh), "原价");
  assert.equal(priceBadge(1_250_000, zh), "× 1.25");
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
