import assert from "node:assert/strict";
import test from "node:test";
import { ownerErrorText } from "../components/settings/market-finance-shared";
import { ApiError } from "./api";
import type { MessageKey, MessageValues } from "./i18n";
import { messages } from "./i18n-all";
import { reversalForm, topupReversalText } from "./topup-reversal";

function translator(locale: "zh-CN" | "en") {
  return (key: MessageKey, values: MessageValues = {}) =>
    messages[locale][key].replace(/\{(\w+)\}/g, (_, name) => String(values[name]));
}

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
  assert.equal(ownerErrorText(t, new ApiError(429, "Too many password attempts.")), t("auth.password.rateLimited"));
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_reused", { orderId: "other-order" })), /other-order/);
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_incoming")), /这是收款编号，请填退款那笔的编号/);
  assert.match(ownerErrorText(t, new ApiError(409, "", "topup_refund_unconfirmed")), /确认.*退款/);
});
