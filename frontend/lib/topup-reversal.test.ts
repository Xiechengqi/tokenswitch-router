import assert from "node:assert/strict";
import test from "node:test";
import { ownerErrorText } from "../components/settings/market-finance-shared";
import { ApiError } from "./api";
import type { MessageKey, MessageValues } from "./i18n";
import { messages } from "./i18n-all";
import { perpayStatus } from "./perpay-review";
import { reversalForm, topupCreditedText, topupReversalText } from "./topup-reversal";

function translator(locale: "zh-CN" | "en") {
  return (key: MessageKey, values: MessageValues = {}) =>
    messages[locale][key].replace(/\{(\w+)\}/g, (_, name) => String(values[name]));
}

test("a confirmed top-up shows the wallet credit and only mentions a fee when charged", () => {
  const order = { amountMinor: 5000, creditAmountMinor: 4750, platformFeeMinor: 250 };
  const free = { ...order, creditAmountMinor: 5000, platformFeeMinor: 0 };
  const zh = translator("zh-CN");
  const en = translator("en");
  assert.equal(topupCreditedText(order, zh), "已入账 $47.50，已扣维护费 $2.50。");
  assert.equal(topupCreditedText(order, en), "Credited $47.50 after a $2.50 fee.");
  assert.equal(topupCreditedText(free, zh), "$50.00 已存入你的钱包。");
  assert.equal(topupCreditedText(free, en), "$50.00 is now in your wallet.");
});

test("all cashiers use the actual debit, even if the wallet was empty", () => {
  const order = { amountMinor: 1000, creditAmountMinor: 950, reversedMinor: 1000, reversedCreditMinor: 950 };
  const zh = translator("zh-CN");
  const en = translator("en");
  assert.equal(topupReversalText(order, zh), "充值已退款，已扣回 $9.50");
  assert.match(topupReversalText(order, en)!, /refunded.*\$9\.50/i);
  assert.equal(topupReversalText({ ...order, reversedCreditMinor: 0 }, zh), "充值已退款，已扣回 $0.00");
  const partial = { ...order, reversedMinor: 500, reversedCreditMinor: 400 };
  assert.equal(topupReversalText(partial, zh), "已入账 $9.50，其中 $4.00 因退款扣回");
  assert.match(topupReversalText(partial, en)!, /\$9\.50.*\$4\.00/);
  assert.equal(topupReversalText({ ...order, reversedMinor: undefined }, zh), null);
});

test("an Alipay correction shows its reversal while the closed original points to it", () => {
  const zh = translator("zh-CN");
  const perpay = { cnyAmountFen: 7180, receivedFen: 5000, expiresAt: null, review: false };
  const original = { amountMinor: 1000, creditAmountMinor: 950, platformFeeMinor: 50, reversedMinor: 0, reversedCreditMinor: 0,
    status: "expired", correctionOrderId: "correction", perpay };
  assert.equal(topupReversalText(original, zh), null);
  assert.equal(perpayStatus(original, zh), zh("walletPage.corrected"));
  const correction = { ...original, amountMinor: 696, creditAmountMinor: 661, platformFeeMinor: 35,
    status: "credited", correctionOrderId: undefined, correctsOrderId: "original" };
  assert.equal(topupReversalText(correction, zh), null);
  assert.match(perpayStatus(correction, zh)!, /6\.61/);
  assert.equal(topupReversalText({ ...correction, reversedMinor: 696, reversedCreditMinor: 661 }, zh), "充值已退款，已扣回 $6.61");
  // A partly reversed payment can still be under review; the page shows both.
  const partial = { ...correction, reversedMinor: 200, reversedCreditMinor: 190, perpay: { ...perpay, review: true } };
  assert.equal(topupReversalText(partial, zh), "已入账 $6.61，其中 $1.90 因退款扣回");
  assert.match(perpayStatus(partial, zh)!, /正在核对/);
});

test("the owner starts at the remaining gross amount and must confirm a manual refund", () => {
  const order = { amountMinor: 1000, reversedMinor: 321, status: "credited", refundRecorded: false };
  assert.deepEqual(reversalForm(order, false), { remaining: 679, canReverse: true, confirmed: false });
  assert.ok(reversalForm(order, true).confirmed);
  assert.ok(reversalForm({ ...order, refundRecorded: true }, false).confirmed);
  assert.ok(!reversalForm({ ...order, reversedMinor: 1000 }, true).canReverse);
  assert.ok(!reversalForm({ ...order, status: "pending" }, true).canReverse);
  assert.ok(!reversalForm({ ...order, gatewayKind: "perpay" }, true).canReverse);
});

test("finance errors explain the password limit and refund reference in Chinese", () => {
  const t = translator("zh-CN");
  assert.equal(ownerErrorText(t, new ApiError(429, "Too many password attempts.")), t("moneyError.passwordLater"));
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_reused", { orderId: "other-order" })), /other-order/);
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_incoming")), /这是收款编号，请填退款那笔的编号/);
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_unconfirmed")), /确认.*退款/);
});
