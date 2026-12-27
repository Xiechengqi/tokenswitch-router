import assert from "node:assert/strict";
import test from "node:test";
import {
  buyQuantityLimit,
  issueCapacity,
  parseVoucherPercent,
  voucherPercent,
  voucherPercentRange,
  voucherPrice,
  voucherPriceLine,
  voucherMaxBatch,
  voucherOrderLane,
  voucherOrderOpen,
  voucherSellerStep,
  voucherSellQuote,
  voucherUnitPrice,
  voucherWaiting,
  type Order,
  type VoucherOrderLimitReason,
  type VoucherOrderStage,
} from "./market-vouchers";

const pricing = { minMultiplierBps: 5_000, maxMultiplierBps: 15_000, usdCnyRateMicros: 6_690_000 };

test("prices are whole percentages of face value within the policy and server limits", () => {
  assert.equal(parseVoucherPercent("95", pricing), 9500);
  assert.equal(voucherPercent(9500), "95");
  assert.equal(parseVoucherPercent("1"), 100);
  assert.equal(parseVoucherPercent("1000"), 100_000);
  for (let bps = 100; bps <= 100_000; bps += 100) {
    assert.equal(parseVoucherPercent(voucherPercent(bps)), bps);
  }
  for (const value of ["", "0", "-1", "0.95", "95.5", "1001", "1e2"]) {
    assert.equal(parseVoucherPercent(value), null);
  }
  assert.equal(voucherPercentRange(5000, 15000), "50%–150%");
  assert.equal(parseVoucherPercent("49", pricing), null);
  assert.equal(parseVoucherPercent("50", pricing), 5000);
  assert.equal(parseVoucherPercent("150", pricing), 15000);
  assert.equal(parseVoucherPercent("151", pricing), null);
  assert.equal(voucherUnitPrice(1000, "USD", parseVoucherPercent("95", pricing)!, pricing), 950);
});

test("vouchers quote discounts and premiums against face value and keep the order rate", () => {
  const zh = (_: string, value: string) => value;
  const en = (value: string) => value;
  assert.equal(voucherPrice(9500, zh), "9.5 折");
  assert.equal(voucherPrice(9500, en), "5% off");
  assert.equal(voucherPrice(10000, zh), "原价");
  assert.equal(voucherPrice(10000, en), "Face value");
  assert.equal(voucherPrice(10500, zh), "溢价 5%");
  assert.equal(voucherPrice(10500, en), "5% above face value");
  assert.equal(voucherPriceLine(9500, 6_686_600, zh), "汇率 6.6866 · 9.5 折");
  assert.equal(voucherPriceLine(9500, 6_686_600, en), "USD/CNY 6.6866 · 5% off");
  assert.equal(voucherPriceLine(9500, null, zh), "面额 9.5 折");
  assert.equal(voucherPriceLine(10000, null, zh), "按面额");
  assert.equal(voucherPriceLine(10000, null, en), "Face value");
});

test("a $1 sale follows the market's rounding and limits in both currencies", () => {
  for (const [bps, usd, cny] of [[4_900, 50, 335], [5_000, 50, 335], [10_000, 100, 669], [15_000, 150, 1004], [15_100, 150, 1004]]) {
    assert.equal(voucherUnitPrice(100, "USD", bps, pricing), usd);
    assert.equal(voucherUnitPrice(100, "CNY", bps, pricing), cny);
  }
  assert.deepEqual(voucherSellQuote(pricing, "zh-CN"), { price: "原价", amount: "¥6.69", range: "5 折至溢价 50%" });
  assert.deepEqual(voucherSellQuote({ ...pricing, usdCnyRateMicros: null }, "en"), {
    price: "Face value", amount: "$1.00", range: "50% off to 50% above face value",
  });
  const discount = { ...pricing, maxMultiplierBps: 5_000 };
  assert.deepEqual(voucherSellQuote(discount, "zh-CN"), { price: "5 折", amount: "¥3.35", range: "5 折" });
  const premium = { ...pricing, minMultiplierBps: 15_000, usdCnyRateMicros: null };
  assert.deepEqual(voucherSellQuote(premium, "zh-CN"), { price: "溢价 50%", amount: "$1.50", range: "溢价 50%" });
});

test("selling needs an open market and $1 after both the balance and issue limit", () => {
  const access = { mintableUnits: "8640000", remainingIssueMinor: 500, outflowsOpen: true };
  assert.equal(issueCapacity(access).canSell, true);
  const paused = issueCapacity({ ...access, outflowsOpen: false });
  assert.equal(paused.canSell, false);
  assert.equal(paused.max(100), 1);
  for (const limited of [{ mintableUnits: "8639999" }, { remainingIssueMinor: 99 }]) {
    const capacity = issueCapacity({ ...access, ...limited });
    assert.equal(capacity.budget, 99);
    assert.equal(capacity.belowMinimum, true);
    assert.equal(capacity.canSell, false);
  }
});

test("only first-time sellers see setup, and a saved account advances to issuing", () => {
  assert.equal(voucherSellerStep(false, false, false), 0);
  assert.equal(voucherSellerStep(false, false, true), 1);
  assert.equal(voucherSellerStep(true, false, false), null);
  assert.equal(voucherSellerStep(false, true, true), null);
  assert.equal(voucherSellerStep(undefined, false, false), null);
  assert.equal(voucherSellerStep(false, undefined, false), null);
});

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
