import assert from "node:assert/strict";
import test from "node:test";
import { sortVoucherListings, voucherErrandAlertCriteria, voucherErrandCoverage } from "./market-voucher-errand";

const pricing = { usdCnyRateMicros: 7_200_000 };
const listing = (over: { stock?: number; priceMinor?: number; currency?: "USD" | "CNY" } = {}) => ({
  faceMinor: 1000,
  stock: 10,
  priceMinor: 900,
  currency: "USD" as const,
  ...over,
});

test("voucher errand coverage rounds up and reports exact cover", () => {
  const exact = voucherErrandCoverage(listing({}), 4000, pricing);
  assert.equal(exact.neededQuantity, 4);
  assert.equal(exact.totalMinor, 3600);
  assert.equal(exact.covers, true);
  const rounded = voucherErrandCoverage(listing({}), 3300, pricing);
  assert.equal(rounded.neededQuantity, 4);
  assert.equal(rounded.totalMinor, 3600);
  assert.equal(rounded.covers, true);
});

test("stock, batch and per-order allowance cap coverage", () => {
  const small = voucherErrandCoverage(listing({ stock: 1 }), 3300, pricing);
  assert.equal(small.covers, false);
  assert.equal(small.upToMinor, 1000);
  const allowance = voucherErrandCoverage(listing({ stock: 20 }), 3300, pricing, 2000);
  assert.equal(allowance.maxQuantity, 2);
  assert.equal(allowance.covers, false);
  assert.equal(allowance.upToMinor, 2000);
});

test("CNY totals compare through the live rate and are incomparable without it", () => {
  const cny = voucherErrandCoverage(listing({ priceMinor: 6480, currency: "CNY" }), 1000, pricing);
  assert.equal(cny.compareMicros, 900000000n);
  const stale = voucherErrandCoverage(listing({ priceMinor: 6480, currency: "CNY" }), 1000, { usdCnyRateMicros: null });
  assert.equal(stale.compareMicros, null);
});

const offer = (id: string, onTimePercent: number | null, releaseMinutes: number | null, sold = 10) => ({
  ...listing(), id, sellerRecord: { sold, buyers: sold, onTimePercent, releaseMinutes, newSeller: !sold },
});

test("what can be bought comes first, then unit price across currencies, the record, speed and server order", () => {
  const items = [
    offer("new", null, null, 0), offer("two", null, null, 2), offer("slow", 95, 10),
    offer("lower", 82, 1), offer("first", 95, 2),
    { ...offer("second", 95, 2), currency: "CNY" as const, priceMinor: 6480 },
    { ...offer("cheap", null, null, 0), priceMinor: 899 }, offer("fast", 95, 0.5),
    { ...offer("off", 100, 0.1), priceMinor: 100, purchasable: false },
  ];
  assert.deepEqual(sortVoucherListings(items, pricing).map((x) => x.id),
    ["cheap", "fast", "first", "second", "slow", "two", "lower", "new", "off"]);
  assert.equal(items[0].id, "new");
});

test("an errand prioritizes coverage, then total cost and the same seller tie breaks", () => {
  const items = [
    { ...offer("short", 100, 1), priceMinor: 100, stock: 1 },
    offer("slow", 95, 10), offer("fast", 95, 2),
    { ...offer("one-card", 80, 12), faceMinor: 2000, priceMinor: 1700 },
    { ...offer("shorter", 90, 1), priceMinor: 100, stock: 1 },
  ];
  const coverage = new Map(items.map((item) => [item.id, voucherErrandCoverage(item, 2000, pricing)]));
  assert.deepEqual(sortVoucherListings(items, pricing, coverage).map((x) => x.id),
    ["one-card", "fast", "slow", "short", "shorter"]);
});

test("an errand rounds its missing balance up to whole-dollar alert criteria", () => {
  assert.deepEqual(voucherErrandAlertCriteria(3299), { amountUsd: 33 });
  assert.deepEqual(voucherErrandAlertCriteria(3300), { amountUsd: 33 });
  assert.deepEqual(voucherErrandAlertCriteria(0), {});
  assert.equal(voucherErrandAlertCriteria(100001), null);
});
