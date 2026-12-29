import assert from "node:assert/strict";
import test from "node:test";
import { chainComparison, chainDecision, chainReviewText, validChainRefundReference } from "./dujiaopay-review";
import type { MessageKey, MessageValues } from "./i18n";
import { messages } from "./i18n-all";

function translator(locale: "zh-CN" | "en") {
  return (key: MessageKey, values: MessageValues = {}) =>
    messages[locale][key].replace(/\{(\w+)\}/g, (_, name) => String(values[name]));
}

test("the cashier and top-up history explain each hold without revealing an unverified transfer", () => {
  const order = { amountMinor: 1000, reviewPayable: "10.0003 USDT", confirmations: 12, minimumConfirmations: 19 };
  const zh = translator("zh-CN");
  const en = translator("en");
  for (const [reviewReason, chinese, english] of [
    ["paid_confirmations_low", "已收到付款，等待链上确认（12/19）", "confirmations (12/19)"],
    ["paid_amount_missing", "还没提供金额", "reported the amount"],
    ["paid_amount_short", "付款金额不足，应付 10.0003 USDT", "short. Amount due 10.0003 USDT"],
    ["paid_method_not_allowed", "币种或网络", "token or network"],
    ["terminal_payment_marker", "付款记录正在核对", "signs of payment"],
  ] as const) {
    assert.ok(chainReviewText({ ...order, reviewReason }, zh)?.includes(chinese));
    assert.ok(chainReviewText({ ...order, reviewReason }, en)?.includes(english));
  }
  assert.equal(chainReviewText({ ...order, reviewReason: null }, zh), null);
  for (const t of [zh, en]) {
    assert.match(chainReviewText({ ...order, reviewReason: null, refundReference: "R_1" }, t)!, /R_1/);
  }
});

test("owner preview compares the exact amounts and only defaults to an eligible credit", () => {
  const payment = { kind: "chain", evidence: "proof", gatewayStatus: "paid", tokenId: "tron-usdt",
    payableAmount: "10.0003", payableTokenId: "tron-usdt", settledAmount: "5", chain: "tron",
    confirmations: 19, minimum: 19, txHash: "hash", creditMinor: 490, feeMinor: 10,
    blocked: null, canCreditOrder: false } as const;
  assert.equal(chainComparison(payment, translator("zh-CN")), "应付 10.0003 USDT · 实收 5 USDT · TRON");
  assert.match(chainComparison({ ...payment, chain: "x-layer", tokenId: "x-layer-usdt0" }, translator("en")), /5 USDT0 · X Layer/);
  assert.equal(chainDecision(payment).decision, "credit_received");
  assert.equal(chainDecision({ blocked: null, canCreditOrder: true }).decision, "credit");
  for (const blocked of ["hash", "currency", "source", "amount", "fee", "risk", "independent", "confirmations"] as const) {
    const { decision, reason } = chainDecision({ blocked, canCreditOrder: false });
    assert.equal(decision, "refund");
    assert.equal(reason, `settings.marketFinance.topupRecovery.blockedCredit.${blocked}`);
    assert.ok(messages.en[reason!] && messages["zh-CN"][reason!]);
  }
  assert.equal(messages["zh-CN"]["settings.marketFinance.topupRecovery.refundNote"], "先自己转回去，再点这里。系统不会退款。");
  for (const value of ["x", "R_1-9", "z".repeat(128)]) assert.ok(validChainRefundReference(value));
  for (const value of ["", " ", "R.9", "A B", "还款", "a".repeat(129)]) assert.ok(!validChainRefundReference(value));
});
