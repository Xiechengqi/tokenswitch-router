import assert from "node:assert/strict";
import test from "node:test";
import { FinancialConfirmCancelled } from "./financial-confirm";
import { interpolate, messages, type AppLocale, type MessageKey, type MessageValues } from "./i18n-all";
import { moneyErrorText } from "./money-errors";
import {
  buyQuantityLimit,
  voucherCheckoutOrders,
  voucherEvidenceHint,
  issueCapacity,
  parseVoucherPercent,
  voucherPercent,
  voucherPercentRange,
  voucherPrice,
  voucherPriceLine,
  voucherMaxBatch,
  voucherOrderLane,
  voucherOrderNext,
  voucherOrderOpen,
  validVoucherOrderLinks,
  voucherRead,
  voucherRecovery,
  voucherRevealReason,
  voucherReopenReason,
  voucherSellerStep,
  voucherSellerText,
  voucherSellerWait,
  voucherSellQuote,
  voucherUnitPrice,
  voucherWaiting,
  voucherWithdrawal,
  type Order,
  type VoucherAccess,
  type VoucherOrderLimitReason,
  type VoucherOrderStage,
} from "./market-vouchers";

const pricing = { minMultiplierBps: 5_000, maxMultiplierBps: 15_000, usdCnyRateMicros: 6_690_000 };

test("reveal prompts prioritize the full selection and count only fresh codes toward 24 hours", () => {
  assert.equal(voucherRevealReason(40_000, 40_000, 50_000), null);
  assert.equal(voucherRevealReason(40_000, 40_000, 10_000), "day");
  assert.equal(voucherRevealReason(49_900, 9_900, 10_000), null);
  assert.equal(voucherRevealReason(40_000, 10_000, 10_000), "day");
  assert.equal(voucherRevealReason(100, 100, 0), "day");
  assert.equal(voucherRevealReason(40_000, 0, 0), null);
  assert.equal(voucherRevealReason(50_000, 0, 0), "batch");
  assert.equal(voucherRevealReason(50_000, 50_000, 10_000), "batch");
  assert.equal(voucherRevealReason(49_900, 49_900), null);
  assert.equal(voucherRevealReason(50_000, 50_000), "batch");
});

test("policy accepts a missing or nonnegative integer reveal threshold only", async (context) => {
  const settings = { policy: { version: 1 }, mintableUnits: "0", remainingIssueMinor: 0 };
  let revealFreeMinor: unknown;
  context.mock.method(globalThis, "fetch", async () => Response.json({ ...settings, revealFreeMinor }));
  for (revealFreeMinor of [undefined, 0, 49_900, 50_000])
    assert.equal((await voucherRead<VoucherAccess>("policy")).revealFreeMinor, revealFreeMinor);
  for (revealFreeMinor of [null, -1, 0.5, "100", true, Number.MAX_SAFE_INTEGER + 1])
    await assert.rejects(voucherRead("policy"), /Invalid voucher settings/);
});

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

test("the issue page explains a reduced wallet amount only when it limits issuance", () => {
  const tokenReserve = { runningOrders: 2, setAsideUnits: "8640000" };
  const access = { mintableUnits: "8640000", remainingIssueMinor: 500, outflowsOpen: true };
  assert.equal(issueCapacity(access).tokenReserve, undefined);
  assert.equal(issueCapacity({ ...access, tokenReserve }).tokenReserve, tokenReserve);
  assert.equal(issueCapacity({ ...access, tokenReserve, remainingIssueMinor: 99 }).tokenReserve, undefined);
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

test("expired buyers can restore through the 24-hour boundary or report a late payment", () => {
  const buyer = { role: "buyer", state: "expired", deadline: "2026-12-28T00:00:00Z", lateState: null } as const;
  const end = Date.parse(buyer.deadline) + 86_400_000;
  assert.equal(voucherRecovery(buyer, end)?.operation, "paid");
  assert.equal(voucherRecovery(buyer, end + 1)?.reason, "tooLate");
  assert.equal(voucherRecovery({ ...buyer, state: "cancelled" }, end)?.operation, "late");
  for (const reason of ["tooLate", "cancelled", "falsePayment", "openRecovery", "noResolver",
    "stock", "financeHold", "paused", "sellerOutflow", "buyerIncoming"]) {
    const action = voucherRecovery({ ...buyer, reopenReason: reason }, end);
    assert.equal(action?.operation, "late");
    assert.equal(action.reason, reason);
    assert.match(voucherReopenReason(reason, (_, zh) => zh), /[\u4e00-\u9fff]/);
    assert.doesNotMatch(voucherReopenReason(reason, en => en), /unavailable|[\u4e00-\u9fff]/);
  }
  for (const lateState of ["open", "closed"])
    assert.equal(voucherRecovery({ ...buyer, lateState }, end), null);
  assert.equal(voucherRecovery({ ...buyer, state: "awaiting_payment" }, end), null);
  const reopenedAs = "b".repeat(48);
  assert.equal(voucherRecovery({ ...buyer, reopenedAs }, end), null);
  assert.equal(voucherOrderLane({ ...order("buyer", "late_review"), reopenedAs }), null);
  assert.equal(voucherOrderOpen({ stage: "awaiting_payment", reopenedAs }), false);
});

test("only a seller can deliver a late case and stock must fit one listing", () => {
  for (const state of ["expired", "cancelled"]) {
    const seller = { role: "seller", state, lateState: "open", deadline: "2026-12-20T00:00:00Z", missingCards: 0 } as const;
    const now = Date.parse("2026-12-29T00:00:00Z");
    const available = voucherRecovery(seller, now);
    assert.equal(available?.operation, "deliver");
    assert.ok(!available.reason);
    const short = voucherRecovery({ ...seller, missingCards: 2 }, now);
    assert.equal(short?.reason, "stock");
    assert.equal(short?.missing, 2);
    assert.equal(voucherRecovery({ ...seller, reopenReason: "paused" }, now)?.reason, "paused");
    assert.equal(voucherRecovery({ ...seller, lateState: "closed" }, now), null);
    assert.equal(voucherRecovery({ ...seller, role: "handler" }, now), null);
  }
});

test("voucher reads accept either link and older records, and reject invalid links", () => {
  const id = "a".repeat(48), other = "b".repeat(48);
  assert.ok(validVoucherOrderLinks({ id }));
  assert.ok(validVoucherOrderLinks({ id, reopenedAs: other, reopenedFrom: null }));
  assert.ok(validVoucherOrderLinks({ id, reopenedFrom: other, reopenedAs: null }));
  assert.ok(!validVoucherOrderLinks({ id, reopenedFrom: other, reopenedAs: other }));
  const chain = { id, reopenedFrom: other, reopenedAs: "c".repeat(48) };
  assert.ok(validVoucherOrderLinks({ ...chain, state: "cancelled" }));
  assert.ok(!validVoucherOrderLinks({ ...chain, state: "paid" }));
  for (const bad of [id, "", "abc", "../orders", "g".repeat(48)]) {
    assert.ok(!validVoucherOrderLinks({ id, reopenedAs: bad }));
    assert.ok(!validVoucherOrderLinks({ id, reopenedFrom: bad }));
  }
});

const translate = (locale: AppLocale) => (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);

test("cancelled flips show the localized cancellation on the card", () => {
  const cancelled = new FinancialConfirmCancelled();
  assert.equal(moneyErrorText(cancelled, translate("zh-CN")), "已取消。");
  assert.equal(moneyErrorText(cancelled, translate("en")), "Cancelled.");
});

test("seller text distinguishes first sales, small samples and low on-time rates", () => {
  const zh = translate("zh-CN");
  const fresh = { sold: 0, buyers: 0, releaseMinutes: null, onTimePercent: null, newSeller: true };
  const first = voucherSellerText(fresh, zh);
  assert.equal(first.sales, "新卖家");
  assert.equal(first.checkout, "还没有成交记录，建议先买小面额。");
  assert.equal(first.inventory, "交满 3 单后，买家会看到你的交卡速度。");
  const two = voucherSellerText({ ...fresh, sold: 2, buyers: 1, newSeller: false }, zh);
  assert.equal(two.sales, "成交 2 单");
  assert.equal(two.delivery, null);
  assert.equal(two.warning, null);
  const usual = { sold: 12, buyers: 7, releaseMinutes: 3, onTimePercent: 90, newSeller: false };
  const standard = voucherSellerText(usual, zh);
  assert.equal(standard.checkout, "近 90 天 · 成交 12 单 · 7 位买家 · 约 3 分钟交卡 · 按时交卡 90%");
  assert.equal(standard.inventory, standard.checkout);
  assert.equal(standard.warning, null);
  const low = voucherSellerText({ ...usual, releaseMinutes: 0.9, onTimePercent: 900 / 11 }, zh);
  assert.equal(low.delivery, "不到 1 分钟交卡");
  assert.equal(low.warning, "按时交卡 82%");
  assert.equal(voucherSellerText({ ...usual, releaseMinutes: 0 }, translate("en")).delivery, "Delivery in under 1 min");
});

test("only buyers waiting within the seller's window get an estimate", () => {
  const zh = translate("zh-CN");
  const paid = { ...order("buyer", "seller_check"), releaseMinutes: 3 };
  assert.equal(voucherSellerWait(paid, zh), "这位卖家通常约 3 分钟交卡。");
  assert.equal(voucherSellerWait({ ...paid, releaseMinutes: null }, zh), null);
  assert.equal(voucherSellerWait({ ...paid, role: "seller" }, zh), null);
  assert.equal(voucherSellerWait({ ...paid, stage: "seller_overdue" }, zh), null);
  assert.equal(voucherSellerWait({ ...paid, stage: "handler" }, zh), null);
});

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (en: string, cn: string) => zh ? cn : en;
  const checkDueAt = "2026-12-29T01:00:00Z", escalatesAt = "2026-12-30T00:00:00Z";
  const freeCancelUntil = "2026-12-29T00:05:00Z";

  test(`order guidance, deadlines and dispute hint in ${locale}`, () => {
    for (const role of ["buyer", "seller"] as const) {
      const buyer = role === "buyer";
      const current = { ...order(role, "seller_check"), checkDueAt, escalatesAt, releaseMinutes: 3 };
      const wait = voucherSellerWait(current, translate(locale));
      const next = (stage: VoucherOrderStage, canBuyElsewhere = false, otherOverdue = false) =>
        voucherOrderNext({ ...current, stage, canBuyElsewhere, otherOverdue }, wait, t);
      assert.equal(next("awaiting_payment"), null);
      assert.equal(next("late_review"), null);
      const onTime = next("seller_check")!;
      assert.ok(onTime.includes(new Date(checkDueAt).toLocaleString()));
      if (buyer) {
        assert.equal(onTime.split(wait!).length, 2);
        assert.match(onTime, zh ? /卡密已锁住/ : /vouchers are locked/);
      } else assert.match(onTime, zh ? /暂停接新单/ : /stop taking orders/);
      const late = next("seller_overdue")!;
      assert.match(late, zh ? /暂停接新单/ : /can’t take new orders|listings are paused/);
      if (buyer) {
        assert.ok(late.includes(new Date(escalatesAt).toLocaleString()));
        assert.match(late, zh ? /发起争议/ : /dispute/);
        assert.ok(!late.includes(wait!));
      } else {
        assert.match(late, zh ? /处理这一单/ : /this order/);
        assert.match(next("seller_overdue", false, true)!, zh ? /处理完逾期订单/ : /all overdue orders/);
      }
      const review = next("handler")!;
      assert.match(review, zh ? /独立处理人.*补充凭据/ : /independent handler.*add evidence/);
      if (buyer) assert.match(review, zh ? /卖家拿不走/ : /can’t take them back/);
      for (const stage of ["seller_overdue", "handler"] as const) {
        const relief = zh ? "不占名额" : "another seller";
        assert.ok(!next(stage)!.includes(relief));
        assert.equal(next(stage, true)!.includes(relief), buyer);
        if (zh) assert.doesNotMatch(next(stage, true)!, /。 /);
      }
    }
    const [forBuyer, forSeller] = [voucherEvidenceHint(true, t), voucherEvidenceHint(false, t)];
    assert.match(forBuyer.button, zh ? /先在上面写付款时间和流水尾号/ : /payment time.*last digits.*above/);
    assert.doesNotMatch(forBuyer.field, zh ? /上面/ : /above/);
    // A seller disputes because the money is missing; they have no transaction ID.
    assert.match(forSeller.button, zh ? /先在上面写明情况/ : /Describe the problem above/);
    assert.doesNotMatch(forSeller.field + forSeller.button, zh ? /流水/ : /transaction ID/);
  });

  test(`withdrawal confirmation and unpaid records in ${locale}`, () => {
    const paid = { role: "buyer", state: "paid", checkDueAt, freeCancelUntil } as const;
    const grace = Date.parse(freeCancelUntil);
    const confirmation = voucherWithdrawal(paid, grace + 1, t)!;
    assert.match(confirmation.trigger, zh ? /没转账，或卖家已退款/ : /didn’t pay.*refund/);
    assert.match(confirmation.confirm, zh ? /撤回付款声明/ : /Withdraw payment report/);
    assert.match(confirmation.warning, zh ? /退回到你账上.*卡密还给卖家.*不会退款/ : /in your account.*returns the vouchers.*won’t refund/);
    assert.equal(confirmation.recorded, true);
    assert.match(confirmation.record, zh ? /会记一次未付款/ : /counts as one unpaid/);
    for (const when of [grace, Date.parse(checkDueAt)]) {
      assert.match(voucherWithdrawal(paid, when, t)!.record, zh ? /不记未付款/ : /won’t count/);
      assert.equal(voucherWithdrawal(paid, when, t)!.recorded, false);
    }
    assert.match(voucherWithdrawal({ ...paid, reopenedFrom: "old" }, grace + 1, t)!.record, zh ? /原单/ : /original/);
    for (const state of ["awaiting_payment", "disputed", "delivered", "cancelled"])
      assert.equal(voucherWithdrawal({ ...paid, state }, grace, t), null);
    assert.equal(voucherWithdrawal({ ...paid, role: "seller" }, grace, t), null);
  });

  test(`blocked checkout explains the counted order and links all sellers in ${locale}`, () => {
    const checkout = { reason: "openOrders", maxMinor: 0, stock: 5, restriction: null } as const;
    const exempt = { id: "free", listingId: "elsewhere", state: "paid" };
    for (const [state, pattern] of [
      ["awaiting_payment", zh ? /付款完成或取消订单/ : /Pay or cancel/],
      ["paid", zh ? /等卖家交卡/ : /seller to deliver/],
      ["disputed", zh ? /等独立处理人/ : /independent handler/],
    ] as const) {
      const held = { id: "blocked", listingId: "another", state };
      const result = voucherCheckoutOrders({ ...checkout, openOrders: [exempt, held], exemptOrderId: exempt.id }, "new", 0, t);
      assert.match(result.reason, pattern);
      assert.deepEqual(result.links.map(o => o.id), ["free", "blocked"]);
      assert.ok(result.links.every(o => o.label === t("View order", "查看订单")));
    }
    const openOrders = ["a", "b", "c"].map(id => ({ id, listingId: id, state: "awaiting_payment" })).concat(exempt);
    assert.deepEqual(voucherCheckoutOrders({ ...checkout, openOrders }, "a", 0, t).links.map(o => o.id), ["free", "a", "b"]);
    const normal = voucherCheckoutOrders({ ...checkout, openOrders, reason: "perOrder", maxMinor: 10_000 }, "a", 1, t);
    assert.deepEqual(normal.links, [{ id: "a", label: t("Open unpaid order", "查看本挂售的待付款订单") }]);
    const orderId = "f".repeat(48);
    const restricted = voucherCheckoutOrders({ ...checkout, openOrders, reason: "restricted",
      restriction: { reason: "falsePayment", orderId } }, "a", 0, t);
    assert.deepEqual(restricted.links, [{ id: orderId, label: t("View decision", "查看裁决订单") }]);
    assert.deepEqual(voucherCheckoutOrders(null, "a", 0, t, orderId).links, restricted.links);
    assert.deepEqual(voucherCheckoutOrders(null, "a", 0, t, "invalid").links, []);
  });
}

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
