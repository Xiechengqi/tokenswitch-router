import assert from "node:assert/strict";
import test from "node:test";
import { sortVoucherErrandListings, voucherErrandAlertCriteria, voucherErrandCoverage } from "./market-voucher-errand";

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

test("covering listings sort cheapest first and ties keep server order", () => {
  const first = { id: "server-first" };
  const second = { id: "server-second" };
  const expensive = { id: "expensive" };
  const uncovered = { id: "uncovered" };
  const cover = (total: number) => ({
    neededQuantity: 1,
    maxQuantity: 1,
    covers: true,
    totalMinor: total,
    upToMinor: 1000,
    compareMicros: BigInt(total) * 1000000n,
  });
  const sorted = sortVoucherErrandListings([uncovered, first, expensive, second], (item) => {
    if (item === first || item === second) return cover(900);
    if (item === expensive) return cover(1000);
    return { ...cover(100), covers: false, compareMicros: null };
  });
  assert.deepEqual(sorted, [first, second, expensive, uncovered]);
});

test("an errand rounds its missing balance up to whole-dollar alert criteria", () => {
  assert.deepEqual(voucherErrandAlertCriteria(3299), { amountUsd: 33 });
  assert.deepEqual(voucherErrandAlertCriteria(3300), { amountUsd: 33 });
  assert.deepEqual(voucherErrandAlertCriteria(0), {});
  assert.equal(voucherErrandAlertCriteria(100001), null);
});
