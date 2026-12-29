import assert from "node:assert/strict";
import test from "node:test";
import { binanceDecision, binancePaymentText, binanceReviewReason, binanceStatus, validRefundReference } from "./binance-pay-review";
import type { MessageKey, MessageValues } from "./i18n";
import { messages } from "./i18n-all";

function translator(locale: "zh-CN" | "en") {
  return (key: MessageKey, values: MessageValues = {}) =>
    messages[locale][key].replace(/\{(\w+)\}/g, (_, name) => String(values[name]));
}

test("Binance decision defaults to the preview and blocked credits explain why", () => {
  assert.deepEqual(binanceDecision({ action: "credit_received", creditMinor: 490, feeMinor: 10 }),
    { action: "credit_received", reason: null });
  assert.equal(binanceDecision({ action: "credit" }).action, "credit");
  for (const reason of ["fee", "precision", "currency", "corrected"] as const) {
    const result = binanceDecision({ action: "blocked", reason });
    assert.equal(result.action, "refund");
    assert.equal(result.reason, `binancePay.owner.blocked.${reason}`);
    assert.match(messages.en[result.reason!], /return/i);
    assert.match(messages["zh-CN"][result.reason!], /退回/);
  }
  assert.equal(translator("zh-CN")("binancePay.owner.compare", { ordered: "10 USDT", received: "5 USDT" }), "订单 10 USDT · 实收 5 USDT");
  assert.match(messages["zh-CN"]["binancePay.owner.refundHint"], /先在币安 App 退回，再点这里/);
  for (const ref of ["A-1", "B".repeat(64)]) assert.ok(validRefundReference(ref));
  for (const ref of ["", "two words", "R_3", "退款", "x".repeat(65)]) assert.ok(!validRefundReference(ref));
});

test("inferred transfers ask for the ID, claimed transfers show the amount and payer conflicts stay private", () => {
  const review = { state: "review", reason: "binance_amount_mismatch" } as const;
  const zh = translator("zh-CN");
  const en = translator("en");
  assert.match(binancePaymentText(review, zh), /可能属于你的付款，填写币安订单编号/);
  assert.doesNotMatch(binancePaymentText(review, en), /USDT|undefined/);
  assert.equal(binancePaymentText({ ...review, received: "5 USDT" }, zh), "实收 5 USDT");
  assert.equal(zh(binanceReviewReason("binance_payer_conflict")), "付款账户需要核对");
  assert.match(zh(binanceReviewReason("binance_amount_mismatch")), /金额/);
  assert.match(zh(binanceReviewReason("binance_currency_mismatch")), /币种/);
  assert.match(zh(binanceReviewReason("binance_outside_window")), /时间/);
  assert.match(binancePaymentText({ ...review, reason: "binance_duplicate_payment" }, en), /don’t pay again/);
});

test("corrections and refunds show the actual result, keeping the original duplicate credit", () => {
  const corrected = { state: "credited_received", reason: null, received: "5 USDT", creditMinor: 490, feeMinor: 10 } as const;
  const refund = { state: "refunded", reason: null, received: "50 USDC", refundReference: "R-1" } as const;
  for (const locale of ["zh-CN", "en"] as const) {
    const t = translator(locale);
    assert.match(binancePaymentText(corrected, t), /5 USDT.*\$4\.90.*\$0\.10/);
    assert.match(binancePaymentText(refund, t), /50 USDC.*R-1/);
  }
  const zh = translator("zh-CN");
  assert.equal(zh(binanceStatus({ status: "expired", correctionOrderId: "c" })!), "已关闭，见更正单");
  assert.equal(zh(binanceStatus({ status: "expired", binancePayments: [refund] })!), "已退回");
  assert.equal(zh(binanceStatus({ status: "credited", correctsOrderId: "o" })!), "更正单已入账");
  assert.equal(zh(binanceStatus({ status: "credited", binancePayments: [refund] })!), "重复付款已退回");
  assert.equal(zh(binanceStatus({ status: "credited", correctionOrderId: "c" })!), "重复付款已入账");
  assert.equal(binanceStatus({ status: "expired" }), null);
});
