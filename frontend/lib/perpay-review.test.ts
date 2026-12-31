import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "./i18n-all";
import type { MessageKey, MessageValues } from "./i18n";
import { perpayChoice, perpayStatus } from "./perpay-review";

test("Alipay payment choices use the verified amounts and show why credit is unavailable", () => {
  const preview = { receivedBlock: null, orderBlock: "short" } as const;
  assert.equal(perpayChoice(preview).decision, "credit_received");
  assert.equal(perpayChoice({ ...preview, orderBlock: null }).decision, "credit", "full or over payment");
  for (const locale of ["zh-CN", "en"] as const) {
    assert.equal(Object.hasOwn(messages[locale], "perpay.owner.block.frozen"), false);
  }
  for (const reason of ["terms", "amount", "risk", "manual"] as const) {
    const choice = perpayChoice({ ...preview, receivedBlock: reason });
    assert.equal(choice.decision, "refund");
    assert.ok(messages.en[choice.reason!] && messages["zh-CN"][choice.reason!]);
  }
});

test("Alipay review hides an unassigned receipt and explains each outcome in both languages", () => {
  const order = { perpay: { cnyAmountFen: 7180, receivedFen: 5000, expiresAt: null, review: true },
    status: "review_required", creditAmountMinor: 661, platformFeeMinor: 35 };
  for (const locale of ["zh-CN", "en"] as const) {
    const t = (key: MessageKey, values: MessageValues = {}) =>
      messages[locale][key].replace(/\{(\w+)\}/g, (_, name) => String(values[name]));
    const review = perpayStatus(order, t)!;
    assert.match(review, /71\.80/);
    assert.doesNotMatch(review, /50\.00/);
    assert.match(review, /请勿重复付款|do not pay again/i);
    const closed = { ...order, status: "cancelled", perpay: { ...order.perpay, review: false } };
    assert.match(perpayStatus(closed, t)!, /未入账|no wallet credit/i);
    assert.match(perpayStatus({ ...closed, refundReference: "RETURN-123" }, t)!, /RETURN-123/);
    assert.match(perpayStatus({ ...closed, correctionOrderId: "other" }, t)!, /更正|correct/i);
    assert.match(perpayStatus({ ...closed, status: "credited", correctsOrderId: "original" }, t)!, /6\.61/);
  }
});
