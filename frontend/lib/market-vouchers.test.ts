import assert from "node:assert/strict";
import test from "node:test";
import {
  buyQuantityLimit,
  voucherMaxBatch,
  voucherOrderLane,
  voucherOrderOpen,
  voucherWaiting,
  type Order,
  type VoucherOrderLimitReason,
  type VoucherOrderStage,
} from "./market-vouchers";

const allowance = (maxMinor: number, reason: VoucherOrderLimitReason = "perOrder") => ({
  maxMinor,
  reason,
});

test("a checkout waits for the listing allowance before permitting cards", () => {
  assert.deepEqual(buyQuantityLimit(1000, 7), { max: 0, reason: "checking" });
  assert.deepEqual(buyQuantityLimit(1000, 250, null), { max: 0, reason: "checking" });
});

test("the account's per-order cap binds as whole cards", () => {
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(10_000)), { max: 10, reason: "perOrder" });
  assert.deepEqual(buyQuantityLimit(2000, 50, allowance(7_000, "openOrders")), { max: 3, reason: "openOrders" });
  assert.deepEqual(buyQuantityLimit(50_000, 50, allowance(10_000)), { max: 0, reason: "perOrder" });
});

test("open orders and wallet limits are named when they bind", () => {
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(4_000, "openOrders")), { max: 4, reason: "openOrders" });
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(0, "openOrders")), { max: 0, reason: "openOrders" });
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(1999, "sellerOutflow")), { max: 1, reason: "sellerOutflow" });
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(1999, "buyerIncoming")), { max: 1, reason: "buyerIncoming" });
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(0, "sellerExposure")), { max: 0, reason: "sellerExposure" });
});

test("stock and batch cap a known allowance", () => {
  assert.deepEqual(buyQuantityLimit(100, 3, allowance(10_000)), { max: 3, reason: "stock" });
  assert.deepEqual(buyQuantityLimit(100, 500, allowance(500_000)), {
    max: voucherMaxBatch,
    reason: "batch",
  });
  assert.deepEqual(buyQuantityLimit(1000, 10, allowance(10_000)), { max: 10, reason: "perOrder" });
});

test("a restricted buyer or an order without dispute coverage cannot reserve", () => {
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(0, "restricted")), { max: 0, reason: "restricted" });
  assert.deepEqual(buyQuantityLimit(1000, 50, allowance(0, "noResolver")), { max: 0, reason: "noResolver" });
});

const order = (role: Order["role"], stage: VoucherOrderStage | null) => ({ role, stage });

test("orders group by who they wait on", () => {
  assert.equal(voucherOrderLane(order("buyer", "awaiting_payment")), "pay");
  assert.equal(voucherOrderLane(order("seller", "awaiting_payment")), null);
  assert.equal(voucherOrderLane(order("seller", "seller_check")), "check");
  assert.equal(voucherOrderLane(order("seller", "seller_overdue")), "check");
  assert.equal(voucherOrderLane(order("buyer", "seller_check")), null);
  assert.equal(voucherOrderLane(order("buyer", "seller_overdue")), null);
  assert.equal(voucherOrderLane(order("seller", "handler")), "handler");
  assert.equal(voucherOrderLane(order("buyer", "handler")), "handler");
  assert.equal(voucherOrderLane(order("buyer", "late_review")), "late");
  assert.equal(voucherOrderLane(order("seller", "late_review")), "late");
  assert.equal(voucherOrderLane(order("buyer", null)), null);
});

test("every pending stage counts as open, a finished order does not", () => {
  for (const stage of ["awaiting_payment", "seller_check", "seller_overdue", "handler", "late_review"] as const)
    assert.equal(voucherOrderOpen({ stage }), true, stage);
  assert.equal(voucherOrderOpen({ stage: null }), false);
});

test("the seller badge separates checks from disputes while retaining overdue status", () => {
  const sold = [
    order("seller", "seller_check"),
    order("seller", "seller_overdue"),
    { ...order("seller", "handler"), sellerOverdue: true },
    order("seller", "late_review"),
    order("seller", "awaiting_payment"),
    order("seller", null),
  ];
  assert.deepEqual(voucherWaiting(sold, "seller"), { waiting: 2, overdue: 2, open: true });
  assert.deepEqual(voucherWaiting([order("seller", "handler")], "seller"), { waiting: 0, overdue: 0, open: true });
  assert.deepEqual(voucherWaiting([order("seller", null)], "seller"), { waiting: 0, overdue: 0, open: false });
});

test("the buyer badge counts orders to pay", () => {
  const bought = [
    order("buyer", "awaiting_payment"),
    order("buyer", "awaiting_payment"),
    order("buyer", "seller_check"),
    order("buyer", "late_review"),
  ];
  assert.deepEqual(voucherWaiting(bought, "buyer"), { waiting: 2, overdue: 0, open: true });
  assert.deepEqual(voucherWaiting([], "buyer"), { waiting: 0, overdue: 0, open: false });
});
