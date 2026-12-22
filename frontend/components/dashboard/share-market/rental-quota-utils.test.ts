import assert from "node:assert/strict";
import test from "node:test";
import { durationText, rentalBalance, trialBalance } from "./rental-quota-utils";
import type { RentalAddonOrder } from "@/lib/types";

const NOW = 1_000_000;
const pack = (patch: Partial<RentalAddonOrder> = {}): RentalAddonOrder => ({
  id: "o", status: "active", unit: "picos", amount: "100", used: "0", endMs: NOW + 1,
  createdAt: "2026-12-22T00:00:00Z", priceMinor: 50, ...patch,
});

test("a plan without packs shows its own remainder", () => {
  const b = rentalBalance({ limit: "1000", used: "360", extra: "0", pending: "0", orders: [] }, NOW)!;
  assert.deepEqual([b.remaining, b.total, b.percent], ["640", "1000", 64]);
});

test("packs extend the total by their full size and are drawn after the plan", () => {
  const b = rentalBalance({ limit: "100", used: "150", extra: "60", pending: "10", orders: [pack({ used: "40" })] }, NOW)!;
  assert.deepEqual([b.base, b.extra, b.held, b.remaining, b.total], ["0", "50", "10", "50", "200"]);
  assert.equal(b.percent, 25);
});

test("reservations come out of the plan first and never go below zero", () => {
  const split = rentalBalance({ limit: "100", used: "90", extra: "100", pending: "30", orders: [pack()] }, NOW)!;
  assert.deepEqual([split.base, split.extra, split.held], ["0", "80", "30"]);
  const over = rentalBalance({ limit: "100", used: "90", extra: "0", pending: "999", orders: [] }, NOW)!;
  assert.deepEqual([over.remaining, over.held], ["0", "10"]);
});

test("expired and unconfirmed packs do not inflate the total", () => {
  const orders = [pack({ endMs: NOW }), pack({ status: "pending" }), pack({ status: "settled" })];
  assert.equal(rentalBalance({ limit: "100", used: "0", extra: "0", pending: "0", orders }, NOW)!.total, "100");
});

test("unlimited and unreported usage have no meter", () => {
  assert.equal(rentalBalance({ used: "5", orders: [] }, NOW), null);
  assert.equal(rentalBalance({ limit: "5", orders: [] }, NOW), null);
});

test("a sliver of quota is still visible", () => {
  assert.equal(rentalBalance({ limit: "10000000", used: "9999999", orders: [] }, NOW)!.percent, 0.01);
});

test("trial budgets keep their own unit and time-only trials have none", () => {
  const base = { phase: "trial" as const, tokensUsed: 0 };
  assert.deepEqual(trialBalance({ ...base, tokenAllowance: 200, tokensRemaining: 50 }),
    { usd: false, total: "200", remaining: "50", percent: 25 });
  assert.equal(trialBalance({ ...base, tokenAllowance: 0, tokensRemaining: 0, valueAllowanceUsdMicros: "4", valueRemainingUsdMicros: "1" })!.usd, true);
  assert.equal(trialBalance({ ...base, tokenAllowance: 0, tokensRemaining: null }), null);
  assert.equal(trialBalance({ ...base, phase: "paid", tokenAllowance: 200, tokensRemaining: 50 }), null);
});

test("durations use the largest whole unit", () => {
  assert.equal(durationText(3 * 86_400_000 + 5, "en"), "3 days");
  assert.equal(durationText(5.5 * 3_600_000, "en"), "5 hours");
  assert.equal(durationText(10, "en"), "1 minute");
});
