import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "./i18n";
import { notificationFeed, notificationHref, notificationKindKey, type UserNotification } from "./user-notifications";

const item: UserNotification = { id: "market:1", category: "wallet", eventKind: "topup_credited",
  objectKind: "topup", objectId: "one", payload: {}, createdAt: "2026-10-28T00:00:00Z", readAt: null };

test("notification center validates the envelope and isolates malformed events", () => {
  const page = notificationFeed({ items: [item, { ...item, createdAt: "bad" }, { ...item, payload: null },
    { ...item, category: "unknown" }, null], unread: 1, nextCursor: null, readThrough: item.id });
  assert.deepEqual(page.items, [item]);
  assert.equal(page.readThrough, item.id);
  for (const value of [null, {}, { items: {}, unread: 0 }, { items: [], unread: -1 }, { items: [], unread: "2" }]) {
    assert.throws(() => notificationFeed(value), /Invalid notification feed/);
  }
});

test("notification center labels cover every category and known new kind in both locales", () => {
  for (const category of ["wallet", "service", "client", "system"] as const) {
    for (const locale of ["en", "zh-CN"] as const) assert.ok(messages[locale][`notificationCenter.category.${category}`]);
  }
  // Owner alerts render their localized title from the payload, so the kind
  // label may fall back to the generic account update.
  const labeled = ["topup_credited", "contract_suspended", "client_offline", "client_recovered", "client_registered", "client_removed", "client_shutdown_by_router_owner", "client_termination_started", "client_termination_decision_required", "share_termination_updated", "share_quota_low", "share_quota_exhausted", "voucher_order_updated", "voucher_seller_changed", "voucher_card_redeemed",
    ...["started", "sold", "failed", "renewal", "renewal_short", "paused", "ended", "declined", "exit_available", "refunded", "claim", "down", "back", "quota_low", "quota_used", "self_use", "private_use"].map((kind) => "share_daily_" + kind),
    "share_pool_reached", "share_pool_bound", "share_pool_failed", "market_access_requested", "market_access_approved", "market_access_rejected",
    "token_balance_low", "token_balance_out", "token_key_limit_low", "token_key_limit_used",
    "token_listing_stopped", "token_listing_resumed", "token_source_verified", "token_source_declined"];
  for (const kind of labeled) {
    const key = notificationKindKey(kind);
    assert.notEqual(key, "notificationCenter.other");
    assert.ok(messages.en[key]);
    assert.ok(messages["zh-CN"][key]);
  }
  for (const kind of ["operator_alert_firing", "operator_alert_resolved"]) {
    const key = notificationKindKey(kind);
    assert.ok(messages.en[key]);
    assert.ok(messages["zh-CN"][key]);
  }
  assert.equal(notificationKindKey("future_kind"), "notificationCenter.other");
});

test("earnings credits open Sell in the wallet and have a localized title", () => {
  const credit = { ...item, eventKind: "earnings_converted", objectKind: "earning_conversion", payload: { href: "https://invalid.test" } };
  assert.equal(notificationHref(credit), "/account/wallet/?task=sell");
  const key = notificationKindKey(credit.eventKind);
  assert.equal(messages["zh-CN"][key], "收益已转入平台余额");
  assert.equal(messages.en[key], "Earnings credited to your balance");
});

test("notification links use existing local routes and cannot follow payload URLs", () => {
  assert.equal(notificationHref({ ...item, eventKind: "client_workspace_ready", objectKind: "client_lease", objectId: "lease/1" }),
    "/?tab=mine&focusKind=clientLease&focusId=lease%2F1&action=workspace");
  for (const eventKind of ["client_workspace_access", "client_workspace_management"]) {
    assert.equal(notificationHref({ ...item, eventKind, objectKind: "client", objectId: "lease/1" }), "/client-market/?view=catalog&scope=mine&recordId=lease%2F1");
  }
  for (const eventKind of ["client_lease_reclaim_scheduled", "client_lease_reclaim_cancelled", "client_lease_reclaimed", "client_egress_changed", "client_ai_unreachable"]) {
    assert.equal(notificationHref({ ...item, category: "client", eventKind, objectKind: "client_lease", objectId: "lease/1" }), "/client-market/?view=catalog&scope=mine&recordId=lease%2F1");
    assert.notEqual(notificationKindKey(eventKind), "notificationCenter.other");
  }
  assert.equal(notificationHref({ ...item, payload: { href: "javascript:alert(1)" } }), "/account/wallet/");
  const voucherOrder = "a".repeat(48);
  for (const role of ["buyer", "seller", "handler"]) {
    const path = notificationHref({ ...item, eventKind: "voucher_order_updated", objectKind: "voucher_order", payload: { role, orderId: voucherOrder, href: "https://invalid.test/" } });
    assert.equal(path, role === "handler" ? `/operations/?section=finance&view=vouchers&voucherOrder=${voucherOrder}` : `/vouchers/?view=${role === "seller" ? "selling" : "mine"}&order=${voucherOrder}`);
  }
  assert.equal(notificationHref({ ...item, eventKind: "voucher_order_updated", payload: { orderId: "one/two?x=1" } }), "/vouchers/?view=mine&order=one%2Ftwo%3Fx%3D1");
  for (const [role, path] of [["buyer", "/share-market/?view=mine&daily=sds_1"], ["provider", "/share-market/?view=selling"]]) {
    assert.equal(notificationHref({ ...item, eventKind: "share_daily_ended", objectKind: "share_daily", objectId: "sds_1", payload: { role } }), path);
  }
  for (const eventKind of ["share_daily_down", "share_daily_back"]) {
    const notice = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two" };
    assert.equal(notificationHref({ ...notice, payload: { role: "buyer" } }), "/share-market/?view=mine&daily=one%2Ftwo");
    assert.equal(notificationHref({ ...notice, payload: { role: "provider" } }), "/share-market/?view=selling&focus=one%2Ftwo");
  }
  for (const eventKind of ["share_daily_renewal", "share_daily_renewal_short", "share_daily_paused"]) {
    assert.equal(notificationHref({ ...item, eventKind, objectKind: "share_daily", objectId: "sds_1", payload: { role: "buyer" } }), "/share-market/?view=mine&daily=sds_1");
  }
  for (const eventKind of ["share_daily_quota_low", "share_daily_quota_used"]) {
    assert.equal(notificationHref({ ...item, eventKind, objectKind: "share_daily", objectId: "sds_1", payload: { role: "buyer" } }), "/share-market/?view=mine&daily=sds_1&adjust=1");
  }
  assert.equal(notificationHref({ ...item, eventKind: "share_pool_reached", objectKind: "share_pool", objectId: "sdg_1" }), "/share-market/?view=pools");
  for (const suspended of [true, false]) {
    assert.equal(notificationHref({ ...item, eventKind: "voucher_seller_changed", objectKind: "voucher_seller", payload: { suspended, href: "https://evil.test" } }), "/vouchers/?view=selling");
  }
  const client = new URL(notificationHref({ ...item, category: "client", objectId: "one&two" }), "https://router.test");
  assert.equal(client.pathname, "/");
  assert.equal(client.searchParams.get("focusId"), "one&two");
  assert.equal(client.searchParams.get("drawerId"), "one&two");
  assert.equal(notificationHref({ ...item, eventKind: "client_termination_claim" }), "/client-market/?terminationId=one");
  assert.equal(notificationHref({ ...item, eventKind: "share_termination_updated", payload: { terminationId: "old/id?x=1", href: "https://evil.test" } }), "/share-market/?terminationId=old%2Fid%3Fx%3D1");
  assert.equal(notificationHref({ ...item, objectKind: "share_termination", objectId: "original", payload: { terminationId: 42 } }), "/share-market/?terminationId=original");
  assert.equal(notificationHref({ ...item, category: "system", objectKind: "client_termination", objectId: "old/id?x=1", payload: { href: "https://evil.test" } }), "/client-market/?terminationId=old%2Fid%3Fx%3D1");
  for (const eventKind of ["share_quota_low", "share_quota_exhausted"]) {
    assert.equal(notificationHref({ ...item, category: "service", eventKind, objectKind: "share_subscription", objectId: "a/b" }), "/share-market/?scope=mine&subscriptionId=a%2Fb");
  }
  assert.equal(notificationHref({ ...item, objectKind: "token_balance", objectId: "buyer", payload: { href: "https://evil.test" } }), `/account/wallet/?amount=1.00&returnTo=${encodeURIComponent("/token-market/?view=keys")}`);
  assert.equal(notificationHref({ ...item, objectKind: "token_key", objectId: "key/1", payload: { href: "javascript:alert(1)" } }), "/token-market/?view=keys&edit=key%2F1");
  assert.equal(notificationHref({ ...item, objectKind: "token_listing", objectId: "s&1", payload: { href: "https://evil.test" } }), "/token-market/?view=selling&share=s%261");
  assert.equal(notificationHref({ ...item, objectKind: "token_source_request", objectId: "request/1", payload: { shareId: "s&1", href: "https://evil.test" } }), "/token-market/?view=selling&share=s%261");
  assert.equal(notificationHref({ ...item, category: "system" }), "/metrics/?tab=alerts");
  assert.equal(notificationHref({ ...item, category: "system", objectKind: "incident", objectId: "a/b?c", payload: { href: "https://invalid.test/" } }), "/metrics/?tab=alerts&incident=a%2Fb%3Fc");
  const access = { ...item, objectKind: "market_access_request", objectId: "mar/1" };
  assert.equal(notificationHref({ ...access, eventKind: "market_access_requested", payload: { productKind: "client_host", targetId: "host/1", targetLabel: "seller", href: "https://evil.test" } }), "/client-market/?view=selling");
  assert.equal(notificationHref({ ...access, eventKind: "market_access_approved", payload: { productKind: "client_host", targetId: "host/1?x=2", href: "https://evil.test" } }), "/client-market/?focus=host%2F1%3Fx%3D2");
  assert.equal(notificationHref({ ...access, eventKind: "market_access_rejected", payload: { productKind: "share", targetLabel: "share/1?x=2", href: "javascript:alert(1)" } }), "/share-market/?focus=share%2F1%3Fx%3D2");
});

test("market alert clicks land on the prefiltered market and never trust payloads", () => {
  const alert = { ...item, eventKind: "market_alert_matched", objectKind: "market_alert", objectId: "mal_1" };
  // Token models open the catalog drawer preselected.
  assert.equal(
    notificationHref({ ...alert, payload: { market: "token", criteria: { model: "claude x" }, link: "https://evil.example/phish" } }),
    `/token-market/?view=catalog&model=${encodeURIComponent("claude x").replace(/%20/g, "+")}`,
  );
  // Share criteria preselect quota, whole and provider family in the shop.
  assert.equal(
    notificationHref({ ...alert, payload: { market: "share", criteria: { whole: false, dailyUsd: 30, provider: "anthropic" } } }),
    "/share-market/?view=shop&dailyUsd=30&family=anthropic",
  );
  assert.equal(
    notificationHref({ ...alert, payload: { market: "share", criteria: { whole: true } } }),
    "/share-market/?view=shop&whole=1",
  );
  // Client criteria preselect the region; a payload link is never reflected.
  assert.equal(
    notificationHref({ ...alert, payload: { market: "client", criteria: { country: "US" }, link: "javascript:alert(1)" } }),
    "/client-market/?country=US",
  );
  // Junk and unknown markets fall back home rather than anywhere attacker-controlled.
  assert.equal(notificationHref({ ...alert, payload: { market: "mars", criteria: {}, link: "https://evil.example" } }), "/");
  assert.equal(notificationHref({ ...alert, payload: {} }), "/");
  assert.equal(notificationKindKey("market_alert_matched") === "notificationCenter.other", false);
  assert.ok(messages.en[notificationKindKey("market_alert_matched")]);
  assert.ok(messages["zh-CN"][notificationKindKey("market_alert_matched")]);
});
