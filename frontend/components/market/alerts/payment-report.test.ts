import assert from "node:assert/strict";
import test from "node:test";
import { notificationHref, type UserNotification } from "@/lib/user-notifications";

test("the owner's payment alert opens the right finance panel using only the order ID", () => {
  const notice: UserNotification = { id: "a", eventKind: "operator_alert_firing", category: "system",
    objectKind: "incident", objectId: "incident", createdAt: "", readAt: null,
    payload: { kind: "market_topup_payment_reported", orderId: "one/two", href: "https://other.example" } };
  assert.equal(notificationHref(notice), "/operations/?section=finance&view=cases&topup=one%2Ftwo#market-finance-topup-recovery");
  assert.equal(notificationHref({ ...notice, payload: { ...notice.payload, gatewayKind: "perpay" } }),
    "/settings/?section=payment_channels&perpayOrder=one%2Ftwo#perpay");
});
