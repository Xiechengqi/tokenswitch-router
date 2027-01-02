import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "./i18n-all";
import { notificationCenterMessagesEn, notificationCenterMessagesZh } from "./notification-center-messages";
import { MARKET_NOTIFICATION_KINDS } from "./market-wallet-api";
import { historyReasonKey, historyStatusKeys } from "./notification-history";
import { groupedMarketAction, groupNotifications, pastNotificationSummary, appendNotificationPage, hasQuotaFit, isNotificationUnread, canMarkNotificationRead, clientLeaseActions, clientNotificationActions, localizedNotice, markNotificationRead, notificationAmount, notificationFeed, notificationHref, notificationCategoryKey, shareAccessActionKey, notificationKindKey, notificationTypeKey, reconcileNotificationPage, shareTrialAction, shouldLoadMoreForUnread, updateNotificationRead, voucherOrderNotice, type UserNotification } from "./user-notifications";
import { marketTarget, takeIntent } from "../components/market/daily/route";
import { linkedItem, loaded, signInTarget } from "../components/market/personal-link";
import sellerNotices from "./seller-notices.test.json";

const item: UserNotification = { id: "market:1", category: "wallet", eventKind: "topup_credited",
  objectKind: "topup", objectId: "one", payload: {}, createdAt: "2026-10-28T00:00:00Z", readAt: null, ended: false };

test("the bell uses voucher rate copy only for paused CNY sales and opens Selling", () => {
  const seller = { ...item, eventKind: "voucher_seller_changed", objectKind: "voucher_seller" };
  for (const rate of ["stale", "missing"]) {
    const payload = { rate, titleZh: "人民币卡密暂停出售", title: "CNY voucher sales paused",
      summaryZh: "汇率更新后自动恢复。", summaryEn: "Sales resume automatically when the rate updates." };
    const notice = { ...seller, payload };
    assert.deepEqual(localizedNotice(notice, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(notice, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.equal(notificationHref(notice), "/vouchers/?view=selling");
  }
  for (const suspended of [true, false]) {
    assert.equal(localizedNotice({ ...seller, payload: { suspended } }, "zh-CN"), null);
  }
});

test("only personal destinations ask guests to sign in, without consuming the link", () => {
  for (const [page, query, expected] of [
    ["share", "view=mine&daily=s1&adjust=overflow", "subscriptions"],
    ["share", "scope=mine", "subscriptions"],
    ["share", "view=selling&focus=s1", "listings"],
    ["share", "view=selling&buyer=b1", "listings"],
    ["token", "view=keys&edit=k1&focus=price", "keys"],
    ["token", "view=usage&order=o1", "usage"],
    ["token", "view=selling&share=s1", "hours"],
    ["client", "terminationId=t1", "settlement"],
    ["client", "scope=mine&recordId=lease%3A1", "rentals"],
    ["account", "amount=20.00", "account"],
  ] as const) {
    const params = new URLSearchParams(query);
    assert.equal(signInTarget(page, params), expected);
    assert.equal(params.toString(), query);
  }
  for (const page of ["share", "token", "client"] as const) {
    for (const query of ["", "view=catalog", "offer=one&dailyUsd=30", "view=pools&pool=g1", "view=selling", "focus=one"]) {
      assert.equal(signInTarget(page, new URLSearchParams(query)), undefined);
    }
  }
});

test("Router health alerts open the local Router tab for both transitions", () => {
  for (const kind of ["router_entry_unreachable", "router_peer_down", "router_database_stuck"]) {
    for (const eventKind of ["operator_alert_firing", "operator_alert_resolved"]) {
      assert.equal(notificationHref({ ...item, category: "system", objectKind: "incident",
        eventKind, payload: { kind, actionPath: "https://other.example" } }), "/metrics/?tab=router");
    }
  }
});

test("only successful reads can rule out a link, including ended subscriptions and older orders", () => {
  const empty = { data: { items: [] }, loading: false };
  const ended = { id: "one", status: "ended" };
  assert.equal(linkedItem("", empty), undefined);
  assert.equal(linkedItem("one", { ...empty, data: { items: [ended] } }), ended);
  assert.equal(linkedItem("one", empty), null);
  assert.equal(loaded(empty, empty), true);
  for (const read of [{ loading: false }, { ...empty, loading: true }, { ...empty, error: "offline" }]) {
    assert.equal(linkedItem("one", read), undefined);
    assert.equal(loaded(read, empty), false);
    assert.equal(loaded(empty, read), false);
  }
});

test("owner decisions use the bilingual snapshot and the open alert's dashboard path", () => {
  const voucher = "a".repeat(48);
  const incident = "/metrics/?tab=alerts&incident=a%2Fb";
  for (const [kind, titleZh, title, summaryZh, summaryEn, actionPath] of [
    ["market_share_daily_claim", "买家对每日额度的某一天提出申诉", "Daily quota day disputed by its buyer",
      "买家申诉 claude-five 12 月 27 日（UTC）「太慢」，涉及 $22.07。卖家不同意退款。编号 sdc_1。",
      "A buyer disputed $22.07 for claude-five on Dec 27 (UTC), citing “Too slow”. The seller declined the refund. ID sdc_1.",
      "/share-market/?view=manage#daily-claims-0"],
    ["market_token_dispute", "Token 市场买家申请复核订单", "Token Market order disputed by its buyer",
      "买家申诉一笔 gpt-6.3-astra 订单「回答的模型不对」，涉及 $0.09。等你裁决。编号 tm_1。",
      "A buyer disputed $0.09 for a gpt-6.3-astra order, citing “Wrong model answered”. Your decision is needed. ID tm_1.",
      "/token-market/?view=manage&tab=risk#tm-claims"],
    ["market_token_review_due", "Token 市场订单需复核", "Token Market review due",
      "一笔 gpt-6.3-astra 订单（$0.09）需要复核：回执冲突。编号 tm_1。",
      "A gpt-6.3-astra order ($0.09) needs review. Conflicting receipt. ID tm_1.",
      "/token-market/?view=manage&tab=risk"],
    ["market_voucher_dispute", "卡密付款需要复核", "Voucher payment needs review",
      `一笔 $50 卡密订单（应付 ¥180.00）需要核对。付款有争议。编号 ${voucher}。`,
      `Check a $50 voucher order (¥180.00 due). The payment is disputed. ID ${voucher}.`,
      "/operations/?section=finance&view=vouchers&voucherOrder=" + voucher],
    ["market_client_compensation_dispute", "Client 退租补偿需要复核", "Client termination compensation needs review",
      "退租补偿最多 $8.00，责任待定，等你裁决。编号 c1。",
      "Compensation for ending the rental is capped at $8.00. Please decide who is responsible. ID c1.",
      "/operations/?section=finance&view=client-terminations"],
  ]) {
    const payload = { kind, titleZh, title, summaryZh, summaryEn, actionPath, href: "https://other.example" };
    const notice: UserNotification = { ...item, eventKind: "operator_alert_firing", category: "system",
      objectKind: "incident", objectId: "a/b", payload };
    assert.deepEqual(localizedNotice(notice, "zh-CN"), { title: titleZh, summary: summaryZh });
    assert.deepEqual(localizedNotice(notice, "en"), { title, summary: summaryEn });
    assert.equal(notificationHref(notice), actionPath);
    assert.equal(notificationHref({ ...notice, eventKind: "operator_alert_resolved" }), incident);
    for (const path of [undefined, "https://other.example", "//other.example", "/\\other.example", "/\t/other.example", "/%2Fother.example"]) {
      assert.equal(notificationHref({ ...notice, payload: { ...payload, actionPath: path } }), incident);
    }
    assert.equal(notificationHref({ ...notice, payload: { ...payload, kind: "host_disk_pressure" } }), incident);
    assert.equal(notificationHref({ ...notice, payload: { ...payload, kind: "database_backup_stale" } }), "/operations/?section=service");
    assert.equal(notificationHref({ ...notice, payload: { ...payload, kind: "database_backup_offsite_stale" } }), "/operations/?section=service");
  }
});

test("personal channel alerts use translated titles and link to delivery settings", () => {
  for (const [eventKind, zh, en] of [
    ["email_unreachable", "你可能收不到邮件通知了", "You may miss email notifications"],
    ["telegram_unreachable", "Telegram 绑定已失效", "Telegram is no longer linked"],
  ]) {
    const alert: UserNotification = { ...item, category: "system", eventKind, objectKind: "notification_channel",
      payload: { code: "bounced", emailFallback: true, href: "https://example.test" } };
    assert.equal(localizedNotice(alert, "zh-CN")?.title, zh);
    assert.equal(localizedNotice(alert, "en")?.title, en);
    assert.equal(notificationHref(alert), "/account/notifications/?tab=channels");
    if (eventKind === "telegram_unreachable") {
      assert.equal(localizedNotice(alert, "zh-CN")?.summary, "Telegram 发不到你了，已改用邮件。可能是你屏蔽了机器人或删除了对话。重新绑定就能恢复。");
      assert.match(localizedNotice(alert, "en")?.summary ?? "", /switched to email/);
      assert.doesNotMatch(localizedNotice({ ...alert, payload: { emailFallback: false } }, "zh-CN")?.summary ?? "", /已改用邮件/);
    }
  }
});

test("delivery history has five status labels in both languages", () => {
  const labels = Object.entries(historyStatusKeys).map(([status, key]) => [status, messages["zh-CN"][key], messages.en[key]]);
  assert.deepEqual(labels, [
    ["sent", "已发送", "Sent"],
    ["pending", "处理中", "Processing"],
    ["failed", "失败", "Failed"],
    ["unconfirmed", "未确认", "Unconfirmed"],
    ["suppressed", "未发送", "Not sent"],
  ]);
});

test("delivery history translates market and legacy reasons without displaying unknown codes", () => {
  const reasons = [
    ["failed", "emailBounced", ["email_bounced"]],
    ["failed", "emailRejected", ["email_rejected"]],
    ["failed", "sendFailed", ["send_failed"]],
    ["failed", "channelUnavailable", ["channel_unavailable", "email_sender_missing", "email_provider_unavailable",
      "telegram_bot_unavailable", "bark_provider_disabled", "bark_provider_unavailable"]],
    ["failed", "config", ["config"]],
    ["failed", "unreachable", ["endpoint_unreachable"]],
    ["failed", "invalidCredential", ["invalid_share_client_credential"]],
    ["pending", "rateLimit", ["rate_limit"]],
    ["pending", "backoff", ["provider_backoff"]],
    ["unconfirmed", "unconfirmed", ["unconfirmed"]],
    ["suppressed", "outdated", ["outdated"]],
    ["suppressed", "merged", ["merged"]],
    ["suppressed", "recipientChanged", ["recipient_changed"]],
    ["suppressed", "channelChanged", ["channel_changed"]],
  ] as const;
  for (const [status, reason, codes] of reasons) {
    for (const failureCode of codes) {
      const key = historyReasonKey({ status, failureCode });
      assert.ok(key);
      assert.equal(key, `account.notifications.historyReason.${reason}`);
      assert.match(messages["zh-CN"][key], /[\u4e00-\u9fff]/);
      assert.match(messages.en[key], /[A-Za-z]/);
    }
  }
  for (const failureCode of ["private_error", "constructor", null]) {
    const failed = historyReasonKey({ status: "failed", failureCode });
    const skipped = historyReasonKey({ status: "suppressed", failureCode });
    assert.ok(failed && skipped);
    assert.deepEqual([messages["zh-CN"][failed], messages.en[failed]], ["发送没有成功。", "Sending failed."]);
    assert.deepEqual([messages["zh-CN"][skipped], messages.en[skipped]], ["没有发送。", "This notification wasn’t sent."]);
  }
  assert.equal(historyReasonKey({ status: "sent" }), null);
  assert.equal(historyReasonKey({ status: "pending" }), null);
});

test("password notices use the localized bell copy and always open account security", () => {
  const eventKind = "login_password_changed";
  const payload = { titleZh: "登录密码已设置", title: "Login password set",
    summaryZh: "以后可以用邮箱加密码登录，邮箱验证码仍然可用。其他设备上的登录已退出。如果不是你设的，请立即用邮箱验证码登录并重设密码。",
    summaryEn: "You can now sign in with your email and password. Email codes still work. Other devices were signed out. If this wasn't you, sign in with an email code and reset your password now.",
    href: "https://example.test" };
  const entry: UserNotification = { ...item, category: "service", eventKind, objectKind: "auth_password_event", payload };
  assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
  assert.equal(notificationHref(entry), "/account/security/");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
  for (const key of [notificationKindKey(eventKind), notificationTypeKey(eventKind)]) {
    assert.equal(messages["zh-CN"][key], "登录密码已修改");
    assert.equal(messages.en[key], "Login password changed");
  }
  assert.equal(messages["zh-CN"][notificationCategoryKey(entry)], "账户安全");
  assert.equal(messages.en[notificationCategoryKey(entry)], "Account security");
  assert.equal(notificationCategoryKey({ ...entry, eventKind: "share_daily_started" }), "notificationCenter.category.service");
});

test("new device notices name the region and open the device list", () => {
  const payload = { titleZh: "新设备登录", title: "New device signed in", country: "US", label: "Chrome · Windows", method: "password",
    summaryZh: "Chrome · Windows（US）用密码登录了你的账号。", summaryEn: "Chrome · Windows (US) signed in to your account with your password." };
  const entry: UserNotification = { ...item, category: "service", eventKind: "login_new_device", objectKind: "login_notice", payload };
  assert.ok(MARKET_NOTIFICATION_KINDS.includes("login_new_device"));
  assert.equal(notificationHref(entry), "/account/security/#devices");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: "新设备登录", summary: "Chrome · Windows（美国）用密码登录了你的账号。" });
  assert.deepEqual(localizedNotice(entry, "en"), { title: "New device signed in", summary: "Chrome · Windows (United States) signed in to your account with your password." });
  const plain = { ...payload, country: undefined, summaryZh: "一台未知设备用邮箱验证码登录了你的账号。" };
  assert.equal(localizedNotice({ ...entry, payload: plain }, "zh-CN")?.summary, plain.summaryZh);
  assert.equal(messages["zh-CN"][notificationCategoryKey(entry)], "账户安全");
  assert.equal(messages.en[notificationKindKey("login_new_device")], "New device signed in");
});

test("exposure notices use the masked summary and a local key management page", () => {
  const entry = { ...item, eventKind: "secret_exposed", objectKind: "secret_exposure",
    payload: { summaryZh: "请更换", summaryEn: "Rotate your key", href: "https://example.org" } };
  assert.equal(localizedNotice(entry, "zh-CN")?.summary, "请更换");
  assert.equal(localizedNotice(entry, "en")?.summary, "Rotate your key");
  assert.equal(notificationHref(entry), "/account/security/#secret-protection");
  assert.equal(notificationHref({ ...entry, payload: { shareKey: true } }), "/account/security/#api-token-title");
  assert.equal(notificationHref({ ...entry, payload: { tokenMarket: true } }), "/token-market/?view=keys");
});

test("seller price changes open only the selling page and use the localized service notice", () => {
  const payload = { titleZh: "挂售价格有变化", title: "Listing price changed", summaryZh: "到手从 4.5 折变成 0.9 折。",
    summaryEn: "Earnings fell from 45% to 9% of list.", href: "https://evil.example", shareId: "someone-else" };
  const entry = { ...item, category: "service" as const, eventKind: "token_offer_changed", objectKind: "token_offer", payload };
  assert.equal(notificationHref(entry), "/token-market/?view=selling");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
  for (const locale of ["zh-CN", "en"] as const) {
    assert.equal(messages[locale][notificationKindKey(entry.eventKind)], messages[locale][notificationTypeKey(entry.eventKind)]);
  }
});

test("verification reminders use only the selling tab and the localized summary", () => {
  const payload = { titleZh: "自定义来源核验快到期了", title: "Custom source verification expires soon",
    summaryZh: "studio-pro 的来源核验明天到期。", summaryEn: "Source verification for studio-pro expires tomorrow.",
    href: "https://evil.example", shareId: "someone-else" };
  const entry = { ...item, category: "service" as const, eventKind: "token_source_expiring", objectKind: "token_verification", payload };
  assert.equal(notificationHref(entry), "/token-market/?view=selling");
  for (const locale of ["zh-CN", "en"] as const) {
    const title = locale === "zh-CN" ? payload.titleZh : payload.title;
    assert.equal(messages[locale][notificationKindKey(entry.eventKind)], title);
    assert.equal(messages[locale][notificationTypeKey(entry.eventKind)], title);
    assert.deepEqual(localizedNotice(entry, locale), { title, summary: locale === "zh-CN" ? payload.summaryZh : payload.summaryEn });
  }
});

test("a renewal result names its deadline and a first review keeps its plain label", () => {
  const entry = { ...item, category: "service" as const, eventKind: "token_source_declined", objectKind: "token_source_request" };
  assert.equal(localizedNotice({ ...entry, payload: { share: "studio-pro", reason: "More proof", validUntilMs: null } }, "en"), null);
  const payload = { titleZh: "自定义来源续期未通过", title: "Custom source renewal declined",
    summaryZh: "1月24日前照常接单。", summaryEn: "Orders continue until Jan 24.", validUntilMs: Date.UTC(2027, 0, 24) };
  assert.deepEqual(localizedNotice({ ...entry, payload }, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
  assert.deepEqual(localizedNotice({ ...entry, payload }, "en"), { title: payload.title, summary: payload.summaryEn });
});

test("price notices open the price cap or the matching subscription", () => {
  assert.equal(notificationHref({ ...item, eventKind: "token_price_up", objectKind: "token_price",
    payload: { official: { astra: {} } } }), "/token-market/");
  for (const eventKind of ["token_price_blocked", "token_price_up"]) {
    const entry = { ...item, eventKind, objectKind: "token_price", objectId: "k/1",
      payload: { summaryZh: "1 折 → 5 折", summaryEn: "90% off → 50% off" } };
    assert.equal(localizedNotice(entry, "zh-CN")?.summary, entry.payload.summaryZh);
    assert.equal(localizedNotice(entry, "en")?.summary, entry.payload.summaryEn);
    assert.equal(notificationHref(entry), "/token-market/?view=keys&edit=k%2F1&focus=price");
    assert.equal(notificationHref({ ...entry, payload: { subscriptionId: "sub/1" } }),
      "/share-market/?view=mine&daily=sub%2F1&adjust=overflow");
  }
});

test("only subscription limit notices use the Router copy and open pay-as-you-go", () => {
  for (const eventKind of ["token_key_limit_low", "token_key_limit_used"]) {
    const entry = { ...item, category: "service" as const, eventKind, objectKind: "token_key", objectId: "k/1",
      payload: { label: "Share night-pro", limitUnits: "43200000" } };
    assert.equal(notificationHref(entry), "/token-market/?view=keys&edit=k%2F1");
    assert.equal(localizedNotice(entry, "zh-CN"), null);
    assert.equal(localizedNotice(entry, "en"), null);

    const payload = { ...entry.payload, subscriptionId: "sub/1", titleZh: "按量继续", title: "Pay-as-you-go",
      summaryZh: "今天最多 $5。", summaryEn: "Today's limit is $5." };
    const subscription = { ...entry, payload };
    assert.equal(notificationHref(subscription), "/share-market/?view=mine&daily=sub%2F1&adjust=overflow");
    assert.deepEqual(localizedNotice(subscription, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(subscription, "en"), { title: payload.title, summary: payload.summaryEn });
  }
});

test("daily groups use the same localized copy as delivery and open the whole list", () => {
  const payload = { items: [{ share: "one" }, { share: "two" }], role: "buyer",
    titleZh: "两项通知", title: "Two updates", summaryZh: "甲、乙", summaryEn: "one, two" };
  for (const eventKind of ["share_daily_down", "share_daily_back", "share_daily_refunded"]) {
    const entry = { ...item, eventKind, objectKind: "share_daily", payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.equal(notificationHref(entry), "/share-market/?view=mine");
    if (eventKind !== "share_daily_refunded") {
      assert.equal(notificationHref({ ...entry, payload: { ...payload, role: "provider" } }), "/share-market/?view=selling");
    }
  }
  const old = { ...item, eventKind: "share_daily_refunded", objectKind: "share_daily", payload: { share: "one", amountUnits: "88" } };
  assert.equal(notificationHref(old), "/share-market/?view=mine&daily=one");
  assert.equal(localizedNotice(old, "zh-CN")?.title, null);
});

test("Client outage notices open only the affected rental and only the waiver opens termination", () => {
  const payload = { leaseId: "a/b", summaryZh: "断线", summaryEn: "Offline" };
  for (const eventKind of ["client_lease_down", "client_lease_back", "client_lease_exit_free"]) {
    const notice = { ...item, eventKind, objectKind: "client_lease", payload };
    const end = eventKind === "client_lease_exit_free";
    assert.equal(notificationHref(notice), "/client-market/?view=catalog&scope=mine&recordId=lease%3Aa%2Fb" + (end ? "&leaseAction=end" : ""));
    assert.equal(clientLeaseActions(notice)?.[0].label, end ? "online.end" : "clientRentals.manage");
    for (const locale of ["en", "zh-CN"] as const) {
      assert.ok(messages[locale][notificationTypeKey(eventKind)]);
      assert.equal(localizedNotice(notice, locale)?.summary, locale === "en" ? payload.summaryEn : payload.summaryZh);
    }
  }
});

test("Client changes and recoveries link each party to their own rental or listing", () => {
  for (const eventKind of ["client_lease_changed", "client_lease_restored"]) {
    const payload = { leaseId: "a/b", role: "buyer", summaryZh: "日本", summaryEn: "Japan" };
    const notice = { ...item, eventKind, category: "client" as const, objectKind: "client_lease", payload };
    const href = "/client-market/?view=catalog&scope=mine&recordId=lease%3Aa%2Fb";
    assert.equal(notificationHref(notice), href + (eventKind === "client_lease_changed" ? "&leaseAction=end" : ""));
    assert.equal(notificationHref({ ...notice, payload: { ...payload, role: "provider", listingId: "host/1" } }),
      "/client-market/?view=selling&focus=host%2F1");
    assert.equal(localizedNotice(notice, "zh-CN")?.summary, "日本");
    assert.equal(localizedNotice(notice, "en")?.summary, "Japan");
  }
});

test("Client deadlines open the exact rental and only offer valid actions", () => {
  const eventKind = "client_lease_expiring";
  const href = "/client-market/?view=catalog&scope=mine&recordId=lease%3Aa%2Fb";
  const payload = { leaseId: "a/b", href: "https://invalid.test", summaryZh: "会删除", summaryEn: "will be deleted" };
  for (const term of ["monthly", "trial", "free", "reclaim"]) {
    const notice = { ...item, eventKind, objectKind: "client_lease", payload: { ...payload, term } };
    const renew = term === "monthly" || term === "trial";
    const actions = clientLeaseActions(notice)!;
    assert.deepEqual(actions.slice(0, -1).map(a => a.href), (renew ? ["renew", "backup"] : ["backup"]).map(action => href + "&leaseAction=" + action));
    assert.equal(actions.at(-1)?.href, "/client-market/?view=catalog&scope=all");
    assert.equal(notificationHref(notice), actions[0].href);
    for (const locale of ["en", "zh-CN"] as const) {
      assert.equal(localizedNotice(notice, locale)?.summary, locale === "en" ? payload.summaryEn : payload.summaryZh);
      for (const { label } of actions) assert.ok(messages[locale][label]);
      assert.ok(messages[locale][notificationTypeKey(eventKind)]);
    }
  }
  for (const eventKind of ["contract_suspended", "contract_terminating_soon", "contract_resumed"]) {
    const notice = { ...item, eventKind, category: "service" as const, payload };
    assert.equal(notificationHref(notice), href);
    assert.equal(localizedNotice(notice, "zh-CN")?.summary, payload.summaryZh);
    assert.equal(localizedNotice(notice, "en")?.summary, payload.summaryEn);
    assert.equal(clientLeaseActions({ ...notice, payload: {} }), null);
  }
  const short = { ...item, eventKind: "renewal_upcoming_shortfall", payload };
  assert.equal(notificationHref(short), href);
  assert.equal(notificationHref({ ...short, payload: {} }), "/account/wallet/");
  const receipt = { ...item, objectKind: "client_termination", eventKind: "client_termination_settled" };
  assert.deepEqual(clientLeaseActions({ ...receipt, payload: { ...payload, role: "buyer" } })?.map(a => a.href),
    [href, "/client-market/?view=catalog&scope=all"]);
  assert.equal(clientLeaseActions({ ...receipt, payload: { ...payload, role: "provider" } }), null);
});

test("seller receipts use the Router's localized snapshot and link to the matching seller view", () => {
  const terminationNotices = [
    {
      eventKind: "client_termination_settled", objectKind: "client_termination", objectId: "term-1",
      payload: { role: "provider", reason: "voluntary", terminationId: "term-1", clientReference: "hempro", amountUnits: "0", walletReturnUnits: "0", compensationUnits: "0", heldUnits: "0" },
      href: "/client-market/?terminationId=term-1",
      zh: ["hempro 的租约已结束", "租客主动退租。"],
      en: ["Rental of hempro has ended", "The renter ended the rental."],
    },
    {
      eventKind: "client_termination_claim", objectKind: "client_termination", objectId: "term-2",
      payload: { role: "provider", action: "opened", terminationId: "term-2", clientReference: "hempro", responseDeadline: "2027-01-01T12:00:00Z" },
      href: "/client-market/?terminationId=term-2",
      zh: ["hempro 的租客申请减免退租补偿", "请在 2027-01-01 12:00 UTC 前减免补偿或申请站长裁决。逾期未回复，剩余补偿自动免除。"],
      en: ["The renter of hempro requested a lower exit fee", "By 2027-01-01 12:00 UTC, reduce or waive the exit fee, or ask the site owner to decide. Otherwise the remaining fee is waived."],
    },
  ];
  for (const { zh, en, href, payload, ...fields } of [...sellerNotices, ...terminationNotices]) {
    const notice = { ...item, ...fields, payload: { ...payload, href: "https://evil.test",
      titleZh: zh[0], title: en[0], summaryZh: zh[1], summaryEn: en[1] } };
    assert.equal(notificationHref(notice), href);
    for (const [locale, [title, summary]] of [["zh-CN", zh], ["en", en]] as const) {
      assert.deepEqual(localizedNotice(notice, locale), { title, summary });
      assert.doesNotMatch(summary, /\$0\.00\b/);
    }
    if (fields.eventKind === "client_termination_settled" || fields.eventKind === "client_termination_claim") {
      assert.equal(notificationAmount(notice), null);
    }
  }
});

test("notification center validates the envelope and isolates malformed events", () => {
  const page = notificationFeed({ items: [item, { ...item, createdAt: "bad" }, { ...item, payload: null },
    { ...item, category: "unknown" }, null], unread: 1, nextCursor: null, readThrough: item.id });
  assert.deepEqual(page.items, [item]);
  assert.equal(page.readThrough, item.id);
  for (const value of [null, {}, { items: {}, unread: 0 }, { items: [], unread: -1 }, { items: [], unread: "2" }]) {
    assert.throws(() => notificationFeed(value), /Invalid notification feed/);
  }
});

test("only a new unread ID starts a keepalive POST and the receipt supplies the count", async context => {
  const now = "2026-10-28T00:01:00Z";
  const readAt = "2026-10-28T00:01:01Z";
  const post = context.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    assert.equal(url, "/v1/notifications/market%3A1/read");
    assert.equal(init.method, "POST");
    assert.equal(init.keepalive, true);
    assert.equal(init.body, "{}");
    return Response.json({ readAt, unread: 5 });
  });
  const pending = new Set(["market:other"]);
  assert.equal(canMarkNotificationRead({ ...item, readAt }, pending), false);
  assert.equal(canMarkNotificationRead(item, pending), true);
  pending.add(item.id);
  const request = markNotificationRead(item.id, undefined, true);
  assert.equal(canMarkNotificationRead(item, pending), false);
  const optimistic = updateNotificationRead(notificationFeed({ items: [item], unread: 4 }), item.id, now);
  assert.equal(optimistic.items[0].readAt, now);
  assert.equal(optimistic.unread, 3);
  const result = await request;
  assert.equal(post.mock.callCount(), 1);
  const confirmed = updateNotificationRead(optimistic, item.id, result.readAt, result.unread);
  assert.equal(confirmed.unread, 5);
  assert.equal(confirmed.items[0].readAt, readAt);
  assert.equal(canMarkNotificationRead(confirmed.items[0], new Set()), false);
});

test("a failed link read restores only that row while another read succeeds", async context => {
  const now = "2026-10-28T00:01:00Z";
  const other = { ...item, id: "market:2" };
  const page = notificationFeed({ items: [item, other], unread: 2, nextCursor: "older", readThrough: "snapshot" });
  context.mock.method(globalThis, "fetch", async () => Response.json({}, { status: 503 }));
  const first = updateNotificationRead(page, item.id, now);
  const both = updateNotificationRead(first, other.id, now);
  assert.equal(both.unread, 0);
  await assert.rejects(markNotificationRead(item.id, undefined, true));
  const restored = updateNotificationRead(both, item.id, null);
  assert.deepEqual(restored, { ...page, items: [item, { ...other, readAt: now }], unread: 1 });
  assert.equal(canMarkNotificationRead(restored.items[0], new Set()), true);
  assert.equal(updateNotificationRead(restored, other.id, now).unread, 1);
});

test("reconciling overlapping reads keeps paged rows and uses the fresh count and boundary", () => {
  const old = { ...item, id: "market:older", createdAt: "2026-10-27T00:00:00Z" };
  const recent = { ...item, id: "market:newer", createdAt: "2026-10-29T00:00:00Z" };
  const current = notificationFeed({ items: [item, old], unread: 4, nextCursor: "older", readThrough: "first" });
  const read = { ...item, readAt: "2026-10-29T01:00:00Z" };
  const page = notificationFeed({ items: [recent, read], unread: 3, nextCursor: "middle", readThrough: "second" });
  assert.deepEqual(reconcileNotificationPage(current, page), { ...page, items: [recent, read, old], nextCursor: "older" });
});

test("notification center labels cover every category and known new kind in both locales", () => {
  for (const category of ["wallet", "service", "client", "system"] as const) {
    for (const locale of ["en", "zh-CN"] as const) assert.ok(messages[locale][`notificationCenter.category.${category}`]);
  }
  // Owner alerts render their localized title from the payload, so the kind
  // label may fall back to the generic account update.
  const labeled = ["topup_credited", "contract_suspended", "client_offline", "client_recovered", "client_registered", "client_removed", "client_shutdown_by_router_owner", "client_termination_started", "client_termination_decision_required", "share_termination_updated", "share_access_granted", "share_access_ended", "share_quota_low", "share_quota_exhausted", "voucher_order_updated", "voucher_seller_changed", "voucher_card_redeemed",
    ...["started", "sold", "failed", "renewal", "renewal_short", "paused", "ended", "declined", "exit_available", "refunded", "claim", "down", "back", "quota_low", "quota_used", "self_use", "private_use"].map((kind) => "share_daily_" + kind),
    "share_pool_reached", "share_pool_bound", "share_pool_failed", "market_access_requested", "market_access_approved", "market_access_rejected",
    "token_balance_low", "token_balance_out", "token_key_limit_low", "token_key_limit_used", "token_claim", "secret_exposed", "login_password_changed", "login_new_device", "usage_high", "token_price_blocked", "token_price_up", "token_offer_changed", "token_source_expiring",
    "token_listing_stopped", "token_listing_resumed", "token_source_verified", "token_source_declined",
    "market_sold", "seller_income_week", "client_ai_unreachable",
    ...["restricted", "released", "dismissed", "refunded", "matured", "unlist_failed"].map((kind) => "token_" + kind)];
  for (const kind of labeled) {
    const key = notificationKindKey(kind);
    assert.notEqual(key, "notificationCenter.other");
    const type = notificationTypeKey(kind);
    assert.doesNotMatch(messages.en[type] + messages["zh-CN"][type], /[{]/, kind);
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

const voucher = { quantity: 2, faceMinor: 1000, payMinor: 7200, currency: "CNY", minutes: 10,
  dueAt: "2026-12-27T16:30:00Z", deliveredBy: "seller", note: "PRIVATE", instructions: "PRIVATE",
  reason: "PRIVATE", question: "PRIVATE", appeal: "PRIVATE", email: "PRIVATE@example.test" };

test("voucher notices tell each party and the handler what happened in both languages", () => {
  for (const [action, roles, zh, en] of [
    ["ordered", "seller", "有人下单了", "New voucher order"],
    ["paymentReminder", "buyer", "还没确认付款", "Payment not confirmed"],
    ["reopened", "seller", "买家说已付款（订单曾超时）", "Buyer reports payment on an expired order"],
    ["paid", "seller", "买家已付款，请核对后交卡", "Buyer says it is paid: check and deliver"],
    ["overdue", "buyer", "卖家超过 1 小时没处理", "The seller hasn’t responded in an hour"],
    ["overdue", "seller", "你的挂售已暂停接新单", "Your listings are paused"],
    ["withdrawn", "seller", "买家撤回了付款声明", "The buyer withdrew their payment report"],
    ["reminder", "seller", "还没交卡", "Still waiting for your cards"],
    ["delivered", "buyer", "卡密已到，去兑换", "Your vouchers have arrived"],
    ["delivered", "seller", "已交卡", "You delivered the vouchers"],
    ["cancelled", "seller", "买家取消了订单", "Buyer cancelled the order"],
    ["expired", "buyer", "订单已超时", "Voucher order expired"],
    ["expired", "seller", "订单超时未付款", "Voucher order expired unpaid"],
    ["disputed", "buyer", "卖家对付款有异议", "The seller disputes your payment"],
    ["disputed", "seller", "买家说已付款，请查收款账户", "The buyer reports payment"],
    ["disputed", "handler", "卡密订单有新争议", "New voucher dispute"],
    ["reversed", "buyer", "卖家报告付款被撤回", "The seller reported a payment reversal"],
    ["reversed", "handler", "付款撤回待核对", "Payment reversal under review"],
    ["reversalConfirmed", "buyer seller", "已确认付款撤回", "Payment reversal confirmed"],
    ["reversalDismissed", "buyer seller", "未认定付款撤回", "Payment reversal dismissed"],
    ["reversalSettled", "buyer seller", "款已补回", "Replacement payment received"],
    ["escalated", "buyer", "卖家逾期没处理，已转给处理人", "The seller missed the deadline"],
    ["escalated", "seller", "逾期未交卡，已转入争议", "Overdue delivery escalated"],
    ["escalated", "handler", "逾期未交卡，争议待处理", "Overdue voucher delivery needs review"],
    ["late", "seller", "买家报告了迟到付款", "Buyer reported a late payment"],
    ["late", "handler", "迟到付款待核对", "Late payment needs review"],
    ["returned", "buyer", "裁决：卡密归还卖家", "Decision: vouchers returned to the seller"],
    ["returned", "seller", "争议已处理，卡密已归还卖家", "Dispute resolved: vouchers returned"],
    ["falsePayment", "buyer seller", "已核实虚假付款", "False payment confirmed"],
    ["clearRestriction", "buyer seller", "本单的买家限制已解除", "Buyer restriction cleared"],
    ["lateClosed", "buyer seller", "迟付案件已结案", "Late payment case closed"],
    ["note", "buyer seller", "订单有新证据", "Evidence added to the order"],
    ["note", "handler", "订单有新回应", "New reply on a voucher order"],
    ["asked", "buyer seller", "处理人有问题要你回答", "The handler has a question for you"],
    ["appealed", "handler", "买家申诉", "Buyer appeal"],
    ["upheld", "buyer", "维持原判", "Decision upheld"],
  ]) {
    for (const role of roles.split(" ")) {
      for (const locale of ["zh-CN", "en"]) {
        const notice = voucherOrderNotice({ ...voucher, action, role }, locale);
        assert.ok(notice, `${action} ${role} ${locale}`);
        assert.ok(notice.title.startsWith(locale === "en" ? en : zh));
        assert.ok(notice.summary);
        const text = notice.title + notice.summary;
        assert.doesNotMatch(text, /PRIVATE|undefined|\{|Invalid Date/);
        if (action === "disputed" && role !== "handler") {
          assert.ok(text.includes(new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(voucher.dueAt))));
          assert.match(text, locale === "en" ? /without your reply/ : /处理人可以直接裁决/);
        }
        if (["disputed", "escalated"].includes(action) && role === "buyer")
          assert.match(text, locale === "en" ? /transaction ID/ : /付款时间和流水号/);
        if (action === "returned" && role === "buyer")
          assert.match(text, locale === "en" ? /Open the order to see why/ : /打开订单看理由/);
        if (action === "paymentReminder")
          assert.match(text, locale === "en" ? /10 min.*I have paid/ : /10 分钟后作废。已转账请点「我已付款」/);
        if (action === "expired" && role === "buyer")
          assert.match(text, locale === "en" ? /24 hours/ : /24 小时/);
        if (action === "reopened") assert.match(text, /¥72\.00/);
        if (action === "overdue") {
          assert.ok(text.includes(new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(voucher.dueAt))));
          assert.equal(text.includes("¥72.00"), role === "seller");
        }
        if (action === "withdrawn") assert.match(text, locale === "en" ? /refund the buyer/ : /请退给买家/);
        if (action === "paid" || action === "reminder") {
          assert.ok(text.includes(new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(voucher.dueAt))));
          assert.equal(text.split("¥72.00").length, 2);
        }
      }
    }
  }
});

test("voucher amounts and receipts distinguish a seller delivery from an award", () => {
  const order = { ...voucher, action: "ordered", role: "seller" };
  assert.equal(voucherOrderNotice(order, "zh-CN")?.summary, "2 张 $10 卡密，等买家付 ¥72.00");
  assert.equal(voucherOrderNotice(order, "en")?.summary, "2 × $10 vouchers. Waiting for the buyer to pay ¥72.00");
  const delivery = { ...order, action: "delivered", currency: "USD", payMinor: 1234 };
  assert.equal(voucherOrderNotice(delivery, "zh-CN")?.summary, "2 张 $10 卡密，已收 $12.34");
  for (const locale of ["zh-CN", "en"]) {
    const award = voucherOrderNotice({ ...delivery, deliveredBy: "handler" }, locale);
    assert.ok(award);
    assert.match(award.title, /裁决：卡密交给买家|vouchers awarded to the buyer/);
    assert.match(award.summary, /打开订单看理由|Open the order to see why/);
    assert.doesNotMatch(award.summary, /12\.34|已收|receipt/);
  }
});

test("old orders omit missing facts and unknown actions fall back to the kind title", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    for (const action of ["ordered", "paid", "delivered", "cancelled", "late", "note", "disputed"]) {
      for (const role of ["buyer", "seller"]) {
        const copy = voucherOrderNotice({ action, role, status: "paid", dueAt: "bad" }, locale);
        assert.ok(copy?.title);
        assert.doesNotMatch(copy.title + copy.summary, /undefined|\{|NaN|Invalid Date|已收|receipt of|\$|¥/);
      }
    }
    assert.equal(voucherOrderNotice({ action: "paid", role: "seller" }, locale)?.summary, "");
    const future = voucherOrderNotice({ ...voucher, action: "future", role: "seller" }, locale);
    assert.equal(future?.title ?? messages[locale][notificationKindKey("voucher_order_updated")],
      locale === "en" ? "Voucher order updated" : "卡密订单已更新");
  }
});

test("earnings credits open Sell in the wallet and have a localized title", () => {
  const credit = { ...item, eventKind: "earnings_converted", objectKind: "earning_conversion", payload: { href: "https://invalid.test" } };
  assert.equal(notificationHref(credit), "/account/wallet/?task=sell");
  const key = notificationKindKey(credit.eventKind);
  assert.equal(messages["zh-CN"][key], "收益已转入平台余额");
  assert.equal(messages.en[key], "Earnings credited to your balance");
});

test("Share trial notices use the Router copy and open the catalog without checkout", () => {
  const base = { ...item, eventKind: "share_daily_ended", objectKind: "share_daily", objectId: "sdt_1" };
  const trial = { role: "buyer", trial: true, titleZh: "试用已结束", title: "Your trial has ended", href: "https://invalid.test/" };
  const offer = { offerId: "sdo_1", minDailyUsd: 15, startingPriceCents: 1800 };
  const buy = { href: "/share-market/?offer=sdo_1&dailyUsd=15", zh: "查看并购买", en: "View and buy" };
  const browse = { href: "/share-market/", zh: "看看其他 Share", en: "Browse Shares" };
  for (const [payload, action] of [
    [{ ...trial, ...offer, reason: "trial_spent",
      summaryZh: "$1 试用额度已用完。没有扣款。新请求会被拒绝。每天 $15 额度，30 天 $18.00 起。",
      summaryEn: "You used all $1 of your trial quota. You were not charged. New requests will be rejected. A $15 daily quota starts at $18.00 for 30 days." }, buy],
    [{ ...trial, reason: "share_deleted",
      summaryZh: "Share 已下架。试用提前结束。没有扣款。新请求会被拒绝。",
      summaryEn: "The Share was taken off the market. Your trial ended early. You were not charged. New requests will be rejected." }, browse],
    [{ ...trial, ...offer, reason: "trial_failed", titleZh: "试用没有开通", title: "Your trial did not start",
      summaryZh: "这次不算，可以再试。没有扣款。每天 $15 额度，30 天 $18.00 起。",
      summaryEn: "This attempt does not count. You can try again. You were not charged. A $15 daily quota starts at $18.00 for 30 days." }, buy],
  ] as const) {
    const entry = { ...base, payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.deepEqual(shareTrialAction(entry), action);
    assert.equal(notificationHref(entry), action.href);
    const params = new URL(action.href, "https://router.example").searchParams;
    assert.equal(marketTarget(params).offer, action === buy ? offer.offerId : undefined);
    assert.equal(takeIntent(params), null);
  }
  assert.equal(notificationHref({ ...base, payload: { ...trial, ...offer, offerId: "one/two&buy=x" } }),
    "/share-market/?offer=one%2Ftwo%26buy%3Dx&dailyUsd=15");
  assert.equal(notificationHref({ ...base, payload: { ...trial, ...offer, minDailyUsd: 0 } }), browse.href);
});

test("the preference includes trials while existing paid Share notices keep their copy and link", () => {
  const eventKind = "share_daily_ended";
  const entry = { ...item, eventKind, objectKind: "share_daily", objectId: "sds_1", payload: {
    role: "buyer", titleZh: "每日额度订阅已结束", title: "Daily quota subscription ended",
    summaryZh: "卖家不再续订。这份订阅不会再扣续订费。", summaryEn: "The seller declined renewal. There will be no further renewal charges.",
  } };
  assert.equal(messages["zh-CN"][notificationTypeKey(eventKind)], "Share 额度或试用已结束");
  assert.equal(messages.en[notificationTypeKey(eventKind)], "Share quota or trial ended");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: entry.payload.titleZh, summary: entry.payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: entry.payload.title, summary: entry.payload.summaryEn });
  assert.equal(shareTrialAction(entry), null);
  assert.equal(notificationHref(entry), "/share-market/?view=mine&daily=sds_1");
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
  for (const eventKind of ["share_daily_down", "share_daily_back", "share_daily_changed"]) {
    const notice = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two" };
    assert.equal(notificationHref({ ...notice, payload: { role: "buyer" } }), "/share-market/?view=mine&daily=one%2Ftwo");
    assert.equal(notificationHref({ ...notice, payload: { role: "provider" } }), "/share-market/?view=selling&focus=one%2Ftwo");
  }
  for (const overflowLimitUsd of [0, 3]) {
    for (const reason of ["offline", "quota"]) {
      const notice = { ...item, eventKind: "share_daily_down", objectKind: "share_daily", objectId: "sub/1", payload: { role: "buyer", reason, overflowLimitUsd } };
      assert.equal(notificationHref(notice), "/share-market/?view=mine&daily=sub%2F1&adjust=overflow");
    }
  }
  for (const eventKind of ["share_daily_renewal", "share_daily_renewal_short", "share_daily_paused"]) {
    assert.equal(notificationHref({ ...item, eventKind, objectKind: "share_daily", objectId: "sds_1", payload: { role: "buyer" } }), "/share-market/?view=mine&daily=sds_1");
  }
  const renewal = { ...item, eventKind: "share_daily_renewal", objectKind: "share_daily", objectId: "s/1" };
  assert.equal(notificationHref({ ...renewal, payload: { role: "buyer", fit: { dailyUsd: 15 } } }),
    "/share-market/?view=mine&daily=s%2F1&adjust=fit");
  assert.equal(notificationHref({ ...renewal, payload: { role: "buyer", fit: { unused: true } } }),
    "/share-market/?view=mine&daily=s%2F1");
  for (const eventKind of ["share_daily_quota_low", "share_daily_quota_used"]) {
    const quota = { ...item, eventKind, objectKind: "share_daily", objectId: "sds_1" };
    assert.equal(notificationHref({ ...quota, payload: { role: "buyer", canAdd: true } }), "/share-market/?view=mine&daily=sds_1&adjust=1");
    assert.equal(notificationHref({ ...quota, payload: { role: "buyer", overflowLimitUsd: 5 } }), "/share-market/?view=mine&daily=sds_1");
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

test("Share requests open the seller inbox and decisions return buyers to the right listing", () => {
  const href = (eventKind: string, targetKind: string, fields = {}) => notificationHref({
    ...item, eventKind, objectKind: "market_access_request", objectId: "req/1",
    payload: { productKind: "share", targetId: "listing_1", targetLabel: "seat/1", targetKind,
      link: "https://example.org/ignore", ...fields },
  });
  for (const target of ["share_seat", "share_daily_offer", "share_daily_pool"]) {
    assert.equal(href("market_access_requested", target), "/account/provider-settings/?tab=access#access-request-req%2F1");
  }
  for (const event of ["market_access_approved", "market_access_rejected"]) {
    assert.equal(href(event, "share_daily_offer", { dailyUsd: 35, whole: false }), "/share-market/?offer=listing_1&dailyUsd=35");
    assert.equal(href(event, "share_daily_offer", { dailyUsd: 10, whole: true }), "/share-market/?offer=listing_1&whole=1");
    assert.equal(href(event, "share_daily_pool"), "/share-market/?view=pools&pool=listing_1");
    assert.equal(href(event, "share_seat"), "/share-market/?focus=seat%2F1");
  }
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

test("an idle listing digest opens the focused Share in the seller workspace", () => {
  const eventKind = "share_daily_listing_idle";
  const entry = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two", payload: {
    items: [{ share: "one" }, { share: "two" }], role: "provider", titleZh: "卖家提醒", title: "Seller notice",
    summaryZh: "挂了 5 天", summaryEn: "Listed for 5 days",
  } };
  assert.equal(notificationHref(entry), "/share-market/?view=selling&focus=one%2Ftwo");
  assert.equal(notificationKindKey(eventKind), "notificationCenter.kind.share_daily_listing_idle");
  assert.equal(notificationTypeKey(eventKind), "marketNotifications.kind.share_daily_listing_idle");
  assert.equal(localizedNotice(entry, "zh-CN")?.summary, entry.payload.summaryZh);
  assert.equal(localizedNotice(entry, "en")?.summary, entry.payload.summaryEn);
});

test("an ending account opens the focused Share and uses the Router copy", () => {
  const eventKind = "share_daily_ending";
  const entry = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two", payload: {
    items: [{ share: "one" }], role: "provider", titleZh: "账号套餐快到期", title: "Your account plan ends soon",
    summaryZh: "one 的账号套餐 1月17日（UTC）到期", summaryEn: "one's account plan ends on Jan 17 (UTC)",
  } };
  assert.equal(notificationHref(entry), "/share-market/?view=selling&focus=one%2Ftwo");
  assert.equal(notificationKindKey(eventKind), "notificationCenter.kind.share_daily_ending");
  assert.equal(notificationTypeKey(eventKind), "marketNotifications.kind.share_daily_ending");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: entry.payload.titleZh, summary: entry.payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: entry.payload.title, summary: entry.payload.summaryEn });
});

test("offline listing warnings use the viewer's clock and only focus a single listing", () => {
  const eventKind = "share_listing_expiring";
  const one = { installationId: "c", shareId: "one/two", listings: 1 };
  const entry: UserNotification = { ...item, category: "service", eventKind, objectKind: "share_daily", objectId: "old",
    payload: { role: "provider", items: [one], titleZh: "Client west 再不上线，1 份挂售会下架", title: "Bring Client west back to keep 1 listing",
      summaryZh: "从 2027-01-01 08:00 UTC 起离线。2027-01-08 08:00 UTC 前恢复。",
      summaryEn: "Offline since 2027-01-01 08:00 UTC. Reconnect by 2027-01-08 08:00 UTC." } };
  assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
  assert.equal(notificationKindKey(eventKind), "notificationCenter.kind.share_listing_expiring");
  assert.equal(notificationTypeKey(eventKind), "marketNotifications.kind.share_listing_expiring");
  assert.equal(notificationCategoryKey(entry), "notificationCenter.category.service");
  assert.equal(messages.en[notificationKindKey(eventKind)], "Listings at risk while your Client is offline");
  assert.equal(messages["zh-CN"][notificationKindKey(eventKind)], "Client 离线，挂售快下架");
  const at = (ms: number) => ms === Date.UTC(2027, 0, 1, 8) ? "A" : ms === Date.UTC(2027, 0, 8, 8) ? "B" : "unexpected";
  assert.equal(localizedNotice(entry, "zh-CN", at)?.summary, "从 A 起离线。B 前恢复。");
  assert.equal(localizedNotice(entry, "en", at)?.summary, "Offline since A. Reconnect by B.");
  assert.equal(notificationHref(entry), "/share-market/?view=selling&focus=one%2Ftwo");
  for (const items of [[{ ...one, listings: 2 }], [one, { ...one, installationId: "d" }]]) {
    assert.equal(notificationHref({ ...entry, payload: { ...entry.payload, items } }), "/share-market/?view=selling");
  }
  assert.equal(isNotificationUnread(entry), true);
  assert.equal(isNotificationUnread({ ...entry, ended: true }), false);
});

test("a failed order opens the focused seller listing with the bilingual refund notice", () => {
  const eventKind = "share_daily_order_failed";
  const entry = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two", payload: {
    role: "provider", titleZh: "有一笔订单没开通", title: "An order could not be activated",
    summaryZh: "night-pro 的一笔订单没开通，$18.00 已退给买家。Client 拒绝了开通。请在 Client 确认存储和供应商状态。",
    summaryEn: "An order for night-pro could not be activated. The buyer was refunded $18.00. The Client refused activation. Check storage and provider status in the Client.",
  } };
  assert.equal(notificationHref(entry), "/share-market/?view=selling&focus=one%2Ftwo");
  assert.equal(notificationKindKey(eventKind), "notificationCenter.kind.share_daily_order_failed");
  assert.equal(notificationTypeKey(eventKind), "marketNotifications.kind.share_daily_order_failed");
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: entry.payload.titleZh, summary: entry.payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: entry.payload.title, summary: entry.payload.summaryEn });
});

test("waiting notices use bilingual Router copy and open the seller listing or buyer subscription", () => {
  const eventKind = "share_daily_order_waiting";
  assert.equal(notificationKindKey(eventKind), "notificationCenter.kind.share_daily_order_waiting");
  assert.equal(notificationTypeKey(eventKind), "marketNotifications.kind.share_daily_order_waiting");
  const listing = { ...item, eventKind, objectKind: "share_daily", objectId: "one/two", payload: {
    role: "provider", titleZh: "有订单在等你恢复", title: "Orders are waiting for your Share",
    summaryZh: "Client 离线，请打开它。", summaryEn: "Your Client is offline. Please start it.",
  } };
  const subscription = { ...listing, eventKind: "share_daily_paused", payload: {
    role: "buyer", waitingStart: true, titleZh: "订阅还没开始", title: "Your subscription hasn’t started yet",
    summaryZh: "$18.00 已冻结，没有扣款。", summaryEn: "$18.00 is reserved. You haven’t been charged.",
  } };
  assert.equal(notificationHref(listing), "/share-market/?view=selling&focus=one%2Ftwo");
  assert.equal(notificationHref(subscription), "/share-market/?view=mine&daily=one%2Ftwo");
  for (const notice of [listing, subscription]) {
    const p = notice.payload;
    assert.deepEqual(localizedNotice(notice, "zh-CN"), { title: p.titleZh, summary: p.summaryZh });
    assert.deepEqual(localizedNotice(notice, "en"), { title: p.title, summary: p.summaryEn });
  }
});

test("usage notices open the affected subscription or the seller's listings", () => {
  const notice = { ...item, eventKind: "usage_high", objectKind: "usage_comparison",
    payload: { role: "buyer", subscriptionId: "s/1", summaryZh: "输入偏高", summaryEn: "High reported input" } };
  assert.equal(localizedNotice(notice, "zh-CN")?.summary, notice.payload.summaryZh);
  assert.equal(localizedNotice(notice, "en")?.summary, notice.payload.summaryEn);
  assert.equal(notificationHref(notice), "/share-market/?view=mine&daily=s%2F1&adjust=usage");
  assert.equal(notificationHref({ ...notice, payload: { tokenMarket: true } }), "/token-market/?view=selling");
  assert.equal(notificationHref({ ...notice, payload: { role: "provider", shareId: "sh" } }), "/share-market/?view=selling&focus=sh");
});

test("grouped updates use the localized snapshot and never focus the first buyer or order", () => {
  for (const [eventKind, objectKind, role, href, zh, en] of [
    ["share_daily_ended", "share_daily", "buyer", "/share-market/?view=mine", "查看订阅", "View subscriptions"],
    ["share_daily_exit_available", "share_daily", "buyer", "/share-market/?view=mine", "查看订阅", "View subscriptions"],
    ["share_daily_ended", "share_daily", "provider", "/share-market/?view=selling", "查看挂售", "View listings"],
    ["share_daily_ended", "token_listing", "provider", "/share-market/?view=selling", "查看挂售", "View listings"],
    ["token_restricted", "token_order", "provider", "/token-market/?view=selling", "查看订单", "View orders"],
    ["token_restricted", "token_order", "buyer", "/token-market/?view=usage", "查看订单", "View orders"],
  ]) {
    const payload = { role, items: [{ shareId: "one", subscriptionId: "s" }, { orderId: "two" }],
      titleZh: "标题", title: "Title", summaryZh: "正文", summaryEn: "Summary" };
    const row = { ...item, eventKind, objectKind, objectId: "first", payload };
    assert.deepEqual(localizedNotice(row, "zh-CN"), { title: "标题", summary: "正文" });
    assert.deepEqual(localizedNotice(row, "en"), { title: "Title", summary: "Summary" });
    assert.deepEqual(groupedMarketAction(row), { zh, en });
    assert.equal(notificationHref(row), href);
    assert.equal(groupedMarketAction({ ...row, ended: true }), null);
    assert.equal(notificationHref({ ...row, ended: true }), href);
  }
  const single = { ...item, eventKind: "token_restricted", objectKind: "token_order", objectId: "o/1", payload: { role: "provider" } };
  assert.equal(groupedMarketAction(single), null);
  assert.equal(notificationHref(single), "/token-market/?view=selling&order=o%2F1");
  assert.equal(notificationHref({ ...item, eventKind: "share_daily_ended", objectKind: "share_daily", objectId: "one",
    payload: { role: "provider", reason: "client_gone", shareId: "one" } }), "/share-market/?view=selling&focus=one");
});

test("daily seller notices focus the listing and the subscription independently", () => {
  const base = { ...item, category: "service" as const, objectKind: "share_daily", objectId: "sub/1&x=2" };
  const payload = { role: "provider", shareId: "share/1?x=#文", subscriptionId: base.objectId, stage: "refund" };
  for (const eventKind of ["share_daily_sold", "share_daily_ended", "share_daily_claim"]) {
    const entry = { ...base, eventKind, payload };
    assert.equal(notificationHref(entry), "/share-market/?view=selling&focus=share%2F1%3Fx%3D%23%E6%96%87&buyer=sub%2F1%26x%3D2");
    assert.equal(notificationHref({ ...entry, payload: { ...payload, shareId: undefined } }), "/share-market/?view=selling");
  }
  for (const eventKind of ["share_daily_started", "share_daily_ended", "share_daily_claim"]) {
    assert.equal(notificationHref({ ...base, eventKind, payload: { ...payload, role: "buyer" } }),
      "/share-market/?view=mine&daily=sub%2F1%26x%3D2");
  }
  for (const stage of ["opened", "reminder"]) {
    assert.equal(notificationHref({ ...base, eventKind: "share_daily_claim", payload: { ...payload, stage, claimId: "c/1" } }),
      "/share-market/?view=selling&claim=c%2F1");
  }
});

test("both sides of a Share sale use the localized bell copy", () => {
  for (const eventKind of ["share_daily_sold", "share_daily_started"]) {
    const payload = { titleZh: "加量已生效", title: "Quota increase is active", summaryZh: "加到每天 $35，已扣 $3.08。", summaryEn: "Increased to $35 a day. You were charged $3.08." };
    const entry: UserNotification = { ...item, category: "service", eventKind, payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
  }
});

test("claim notices link to the exact seller row or buyer order", () => {
  for (const market of ["share", "token"]) {
    const entry = { ...item, eventKind: market === "share" ? "share_daily_claim" : "token_claim",
      objectKind: market === "share" ? "share_daily" : "token_order", objectId: "id/1",
      payload: { stage: "reminder", role: "provider", claimId: "case/1", summaryZh: "请回应", summaryEn: "Reply" } };
    assert.equal(localizedNotice(entry, "zh-CN")?.summary, "请回应");
    assert.equal(localizedNotice(entry, "en")?.summary, "Reply");
    assert.equal(notificationHref(entry), `/${market}-market/?view=selling&claim=case%2F1`);
    assert.equal(notificationHref({ ...entry, payload: { ...entry.payload, stage: "opened" } }),
      `/${market}-market/?view=selling&claim=case%2F1`);
    const manual = { ...entry, payload: { role: "provider", stage: "manual", claimId: "case/1",
      summaryZh: "由站长处理，你不用操作。", summaryEn: "The site admin will decide. No action needed." } };
    assert.equal(notificationHref(manual), "/account/provider-settings/?tab=income");
    assert.equal(localizedNotice(manual, "zh-CN")?.summary, manual.payload.summaryZh);
    assert.equal(localizedNotice(manual, "en")?.summary, manual.payload.summaryEn);
    assert.equal(notificationHref({ ...entry, payload: { role: "buyer", stage: "declined" } }),
      market === "share" ? "/share-market/?view=mine&daily=id%2F1" : "/token-market/?view=usage&order=id%2F1");
  }
});

test("account and earnings notices show the complete wallet banner text", () => {
  for (const [state, key] of [["started", "marketWallet.hold.account"], ["earnings", "marketWallet.hold.earnings"]] as const) {
    const payload = { state, titleZh: "核对", title: "Review", summaryZh: messages["zh-CN"][key], summaryEn: messages.en[key] };
    const entry = { ...item, eventKind: "finance_hold", objectKind: "finance_case", payload };
    for (const locale of ["zh-CN", "en"] as const) {
      assert.equal(localizedNotice(entry, locale)?.summary, messages[locale][key]);
    }
  }
});

test("finance hold notices use the localized state and open the wallet", () => {
  for (const state of ["started", "ended"]) {
    const payload = state === "started"
      ? { state, titleZh: "你的账户正在核对账目", title: "We’re checking your account", summaryZh: "不用充值。", summaryEn: "No top-up is needed." }
      : { state, titleZh: "核对完成，账户已恢复", title: "Review complete", summaryZh: "现在可以正常充值、付款和续租。", summaryEn: "You can pay again." };
    const entry = { ...item, eventKind: "finance_hold", objectKind: "finance_case", payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.equal(notificationHref(entry), "/account/wallet/");
  }
});

test("Binance payment outcomes use bilingual wallet receipts and the local order link", () => {
  for (const [eventKind, titleZh, title] of [
    ["topup_credited_received", "充值已更正", "Top-up corrected"],
    ["topup_refunded", "付款已在币安退回", "Payment returned on Binance"],
    ["topup_duplicate_payment", "重复付款核对中", "Extra payment under review"],
  ]) {
    const payload = { titleZh, title, summaryEn: "Payment details", summaryZh: "付款详情", url: "https://evil.invalid" };
    const entry = { ...item, eventKind, objectId: "correction/1", payload };
    assert.equal(messages["zh-CN"][notificationTypeKey(eventKind)], titleZh);
    assert.equal(messages.en[notificationKindKey(eventKind)], title);
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title, summary: payload.summaryEn });
    assert.equal(notificationHref(entry), "/wallet-checkout/?topup=correction%2F1");
  }
});

test("DujiaoPay outcomes use the channel receipt in the bell and open the local order", () => {
  for (const [eventKind, titleZh, title] of [
    ["topup_credited_received", "充值已入账", "Top-up credited"],
    ["topup_refunded", "付款已退回", "Payment returned"],
  ]) {
    const payload = { channel: "dujiaopay", titleZh, title, summaryEn: "DujiaoPay payment", summaryZh: "DujiaoPay 付款" };
    const entry = { ...item, eventKind, objectId: "payment/1", payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title, summary: payload.summaryEn });
    assert.equal(notificationHref(entry), "/wallet-checkout/?topup=payment%2F1");
  }
});

test("old and new payment notices use the exact top-up even with no orderId in the payload", () => {
  for (const eventKind of ["topup_review_required", "topup_payment_not_found"]) {
    const notice = { ...item, eventKind, objectId: "one/two" };
    assert.equal(notificationHref(notice), "/wallet-checkout/?topup=one%2Ftwo");
    const payload = { titleZh: "充值", title: "Top-up", summaryZh: "等站长核对", summaryEn: "Waiting for review", orderId: "other" };
    assert.equal(notificationHref({ ...notice, payload }), notificationHref(notice));
    assert.equal(localizedNotice({ ...notice, payload }, "zh-CN")?.summary, payload.summaryZh);
    assert.equal(localizedNotice({ ...notice, payload }, "en")?.summary, payload.summaryEn);
  }
});

test("reversal receipts open the exact order and keep the fallback for older receipts", () => {
  const old = { ...item, eventKind: "topup_reversed", objectId: "refund/1", payload: { amountMinor: 500 } };
  assert.equal(localizedNotice(old, "zh-CN"), null);
  assert.equal(notificationHref(old), "/wallet-checkout/?topup=refund%2F1");
  const payload = { titleZh: "充值已冲正", title: "Top-up reversed", summaryZh: "从钱包扣回 $2.00。", summaryEn: "We deducted $2.00." };
  const entry = { ...old, payload };
  assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
  assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
  const signal = { ...item, category: "system" as const, eventKind: "operator_alert_firing", objectKind: "incident",
    payload: { kind: "market_binance_possible_refund", orderId: "credited-1" } };
  assert.equal(notificationHref(signal), "/operations/?section=finance&view=cases&topup=credited-1");
});

test("Alipay review outcomes use the local order and the bilingual receipt", () => {
  for (const eventKind of ["topup_credited_received", "topup_refunded", "topup_closed_unpaid"]) {
    const payload = { channel: "perpay", titleZh: "支付宝充值", title: "Alipay top-up", summaryEn: "Alipay receipt", summaryZh: "支付宝付款详情" };
    const entry = { ...item, eventKind, objectId: "order/1", payload };
    assert.deepEqual(localizedNotice(entry, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(entry, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.equal(notificationHref(entry), "/wallet-checkout/?topup=order%2F1");
  }
});

test("an idle release warning opens the exact rental without a backup action", () => {
  const actions = clientLeaseActions({ ...item, eventKind: "client_lease_expiring", payload: { leaseId: "a/b", term: "idle" } });
  assert.deepEqual(actions, [{ label: "clientMarket.idle.keep", href: "/client-market/?view=catalog&scope=mine&recordId=lease%3Aa%2Fb" }]);
});

test("upstream account service bells use the first current Share and count accounts in both languages", () => {
  for (const eventKind of ["share_account_failed", "share_account_ok"] as const) {
    const failed = eventKind === "share_account_failed";
    const account = { name: "Blue<Sea>", shares: [{ id: "alpha/b&c" }, { id: "birch" }] };
    const entry: UserNotification = { ...item, category: "service", eventKind, objectKind: "share_account",
      payload: { accounts: [account], href: "https://untrusted.test" } };
    assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
    assert.equal(notificationCategoryKey(entry), "notificationCenter.category.service");
    assert.equal(notificationHref(entry), "/?focusKind=share&focusId=alpha%2Fb%26c");
    assert.equal(localizedNotice(entry, "zh-CN")?.title, failed ? "账号需要重新登录：Blue<Sea>" : "账号已恢复：Blue<Sea>");
    assert.equal(localizedNotice(entry, "en")?.title, failed ? "Sign in again: Blue<Sea>" : "Account works again: Blue<Sea>");
    for (const key of [notificationKindKey(eventKind), notificationTypeKey(eventKind)]) {
      assert.equal(messages["zh-CN"][key], failed ? "上游账号登录失效" : "上游账号已恢复");
      assert.equal(messages.en[key], failed ? "Upstream account sign-in expired" : "Upstream account works again");
    }
    const group = { ...entry, payload: { accounts: [account, account, account] } };
    assert.equal(localizedNotice(group, "zh-CN")?.title, failed ? "3 个账号需要重新登录" : "3 个账号已恢复");
    assert.equal(localizedNotice(group, "en")?.title, failed ? "3 accounts need a new sign-in" : "3 accounts work again");
    assert.equal(notificationHref({ ...entry, payload: {} }), "/");
    assert.equal(localizedNotice({ ...entry, payload: { accounts: [{ name: "private@example.test" }] } }, "en"), null);
  }
});

test("owner console bells name the Client once and link to its drawer or My Clients", () => {
  for (const eventKind of ["client_console_down", "client_console_back"] as const) {
    const down = eventKind === "client_console_down";
    const client = { installationId: "alpha/b&c", clientLabel: "hempro" };
    const single: UserNotification = { ...item, eventKind, category: "client", objectKind: "client_console",
      objectId: client.installationId, payload: { clients: [client], href: "https://untrusted.test" } };
    const group = { ...single, payload: { clients: [client, client, client] } };
    assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
    assert.equal(notificationCategoryKey(single), "notificationCenter.category.client");
    assert.equal(notificationHref(single), "/?focusKind=client&focusId=alpha%2Fb%26c&drawerKind=client&drawerId=alpha%2Fb%26c");
    assert.equal(notificationHref(group), "/?tab=mine&view=client");
    for (const locale of ["zh-CN", "en"] as const) {
      const zh = locale === "zh-CN";
      for (const key of [notificationKindKey(eventKind), notificationTypeKey(eventKind)]) {
        assert.equal(messages[locale][key], zh ? (down ? "Client 控制台打不开" : "Client 控制台已恢复")
          : (down ? "Client console unreachable" : "Client console is back"));
      }
      const copy = localizedNotice(single, locale)!;
      assert.equal(copy.title, zh ? (down ? "Client 控制台打不开：hempro" : "Client 控制台已恢复：hempro")
        : (down ? "Client console unreachable: hempro" : "Client console is back: hempro"));
      assert.equal(copy.summary, down ? (zh ? "有心跳但控制台打不开。请在那台机器上重启 tokenswitch-client。"
        : "It still sends heartbeats. Restart tokenswitch-client on that machine.") : null);
      assert.equal(localizedNotice(group, locale)?.title, zh ? (down ? "3 台 Client 控制台打不开" : "3 台 Client 控制台已恢复")
        : (down ? "3 Client consoles unreachable" : "3 Client consoles are back"));
      for (const entry of [single, group]) {
        const actions = clientNotificationActions(entry)!;
        assert.equal(actions.length, 1);
        assert.equal(actions[0].href, notificationHref(entry));
        assert.equal(messages[locale][actions[0].label], entry === single ? (zh ? "查看这台 Client" : "View this Client")
          : (zh ? "查看我的 Client" : "View my Clients"));
      }
      assert.equal([copy.title, copy.summary].join("").split("hempro").length, 2);
    }
    for (const clientLabel of ["person@example.test", "192.0.2.1", ""]) {
      assert.equal(localizedNotice({ ...single, payload: { clients: [{ clientLabel }] } }, "en"), null);
    }
  }
});

function accessBell(eventKind: string, shares: unknown): UserNotification {
  return { ...item, eventKind, category: "service", objectKind: "share_access", objectId: "a/b&c",
    payload: { shares, href: "https://untrusted.example", subscriptionId: "unrelated" } };
}

test("manual Share access names the Share once, uses local time and opens My Shares after access ends", () => {
  const one = { id: "a/b&c", name: "alpha", expiresAtMs: 1234, unit: "picos", limit: "700000000000000", period: "accountReset" };
  const other = { id: "beta", name: "beta", expired: true };
  const local = (ms: number) => "local-" + ms;
  for (const eventKind of ["share_access_granted", "share_access_ended"] as const) {
    const start = eventKind === "share_access_granted";
    const single = accessBell(eventKind, [one]);
    const group = accessBell(eventKind, [one, other]);
    assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
    assert.equal(notificationCategoryKey(single), "notificationCenter.category.shareAccess");
    assert.equal(notificationHref(single), start ? "/?focusKind=share&focusId=a%2Fb%26c" : "/?tab=mine");
    assert.equal(notificationHref(group), "/?tab=mine");
    for (const locale of ["zh-CN", "en"] as const) {
      const zh = locale === "zh-CN";
      const copy = localizedNotice(single, locale, local)!;
      assert.equal(copy.title, zh ? (start ? "你可以使用 alpha 了" : "alpha 已停止对你开放")
        : (start ? "You can now use alpha" : "Your access to alpha has ended"));
      assert.ok(copy.summary && !copy.summary.includes(copy.title!));
      if (start) {
        assert.ok(copy.summary.includes(zh ? "额度：每个账号周期 $700。有效期到 local-1234。" : "Allowance: $700, resets with the account. Valid until local-1234."));
        assert.doesNotMatch(localizedNotice(accessBell(eventKind, [other]), locale)!.summary!, /额度|Allowance/);
      } else {
        const expired = localizedNotice(accessBell(eventKind, [other]), locale)!;
        assert.equal(expired.title, zh ? "beta 的使用权限已到期" : "Your access to beta has expired");
        assert.doesNotMatch(expired.summary!, /主人关闭|turned off/);
      }
      const many = localizedNotice(group, locale, local)!;
      assert.equal(many.title, zh ? (start ? "你可以使用 2 个新的 Share" : "2 个 Share 已停止对你开放")
        : (start ? "You can now use 2 new Shares" : "Your access to 2 Shares has ended"));
      assert.match(many.summary!, /alpha.*\nbeta/);
      assert.doesNotMatch(many.summary!, /@|。 /);
      assert.equal(messages[locale][shareAccessActionKey(single)], zh ? (start ? "查看 Share" : "打开控制台")
        : (start ? "Open Share" : "Open dashboard"));
    }
  }
});

test("Chinese Share grants put the period before the localized token limit", () => {
  const entry = accessBell("share_access_granted", [
    { id: "alpha", name: "alpha", unit: "tokens", limit: "1000000", period: "lifetime" },
    { id: "beta", name: "beta", unit: "tokens", limit: "500000", period: "day" },
  ]);
  const summary = localizedNotice(entry, "zh-CN")!.summary!;
  assert.ok(summary.includes("alpha。额度：总共 100万 tokens。"));
  assert.ok(summary.includes("beta。额度：每天 50万 tokens。"));
});

test("only manual quota notices use the dashboard, truncating USD and respecting lifetime limits", () => {
  const share = { id: "a/b&c", name: "alpha", unit: "picos", used: "699999999999999", limit: "700000000000000", resetsAtMs: 2000 };
  for (const eventKind of ["share_quota_low", "share_quota_exhausted"]) {
    const low = eventKind === "share_quota_low";
    const entry = accessBell(eventKind, [share]);
    const rental = { ...entry, objectKind: "share_subscription" };
    assert.equal(notificationHref(entry), "/?focusKind=share&focusId=a%2Fb%26c");
    assert.equal(notificationHref(rental), "/share-market/?scope=mine&subscriptionId=a%2Fb%26c");
    assert.equal(localizedNotice(rental, "en"), null);
    assert.equal(shareAccessActionKey(rental), "notificationCenter.view");
    for (const locale of ["en", "zh-CN"] as const) {
      const zh = locale === "zh-CN";
      const copy = localizedNotice(entry, locale, ms => "local-" + ms)!;
      assert.equal(copy.title, zh ? (low ? "alpha 的额度剩余不足 20%" : "alpha 的额度已用完")
        : (low ? "Less than 20% of your allowance on alpha is left" : "Your allowance on alpha is used up"));
      assert.match(copy.summary!, /local-2000/);
      assert.ok(copy.summary!.includes(low ? "$699.99" : "$700"));
      assert.ok(!copy.summary!.includes(copy.title!));
      assert.equal(messages[locale][shareAccessActionKey(entry)], zh ? "查看用量" : "View usage");
      const total = localizedNotice(accessBell(eventKind, [{ ...share, resetsAtMs: null }]), locale)!;
      assert.doesNotMatch(total.summary!, /重置|恢复|Resets|until/);
      const token = localizedNotice(accessBell(eventKind, [{...share, unit:"tokens", limit:"1000000", used:"990000"}]), locale)!;
      assert.ok(token.summary!.includes(zh ? "100万" : "1 M"));
    }
  }
});

const legacyQuota = { id: "a/b&c", name: "alpha", unit: "picos", used: "80000000000000",
  limit: "100000000000000", resetsAtMs: 2000 };

test("legacy Share quota notices without own keep the exact grantee copy, button and link", () => {
  for (const kind of ["share_quota_low", "share_quota_exhausted"]) {
    const low = kind === "share_quota_low";
    const entry = accessBell(kind, [legacyQuota]);
    assert.equal(notificationCategoryKey(entry), "notificationCenter.category.shareAccess");
    assert.equal(notificationHref(entry), "/?focusKind=share&focusId=a%2Fb%26c");
    const local = (ms: number) => "local-" + ms;
    assert.deepEqual(localizedNotice(entry, "zh-CN", local), {
      title: low ? "alpha 的额度剩余不足 20%" : "alpha 的额度已用完",
      summary: low ? "已用 $80.00 / $100，local-2000 重置。用完后新的请求会被拒绝。需要更多额度，请联系主人。"
        : "已用完 $100，新的请求会被拒绝，local-2000 恢复。想提前恢复，请联系主人。",
    });
    assert.deepEqual(localizedNotice(entry, "en", local), {
      title: low ? "Less than 20% of your allowance on alpha is left" : "Your allowance on alpha is used up",
      summary: low ? "$80.00 of $100 used. Resets local-2000. New requests are refused once it runs out. Ask the owner if you need more."
        : "$100 used. New requests are refused until local-2000. Ask the owner if you need more sooner.",
    });
    assert.equal(messages["zh-CN"][shareAccessActionKey(entry)], "查看用量");
    assert.equal(messages.en[shareAccessActionKey(entry)], "View usage");
  }
});

test("false or malformed own flags keep both Share quota notices in the grantee view", () => {
  for (const kind of ["share_quota_low", "share_quota_exhausted"]) {
    const legacy = accessBell(kind, [legacyQuota]);
    for (const own of ["true", 1, null, false]) {
      const entry = accessBell(kind, [{ ...legacyQuota, own, accountWindow: "seven_day", remainingPercent: 23, observedMs: 1000 }]);
      for (const locale of ["en", "zh-CN"]) {
        assert.deepEqual(localizedNotice(entry, locale), localizedNotice(legacy, locale));
      }
      assert.equal(notificationCategoryKey(entry), notificationCategoryKey(legacy));
      assert.equal(shareAccessActionKey(entry), shareAccessActionKey(legacy));
      assert.equal(notificationHref(entry), notificationHref(legacy));
    }
  }
});

test("own Share limits use local reading and reset times and open the limit editor", () => {
  const base = { ...legacyQuota, own: true, name: "demo-share" };
  for (const eventKind of ["share_quota_low", "share_quota_exhausted"]) {
    const low = eventKind === "share_quota_low";
    const share = { ...base, used: low ? base.used : base.limit };
    for (const id of [null, 1, "", "a b", "a\nb", "owner@example.com", "192.0.2.1", "::1", "a".repeat(321)]) {
      assert.equal(notificationHref(accessBell(eventKind, [{ ...share, id }])), "/?tab=mine");
    }
    for (const locale of ["en", "zh-CN"] as const) {
      const zh = locale === "zh-CN";
      const local = (ms: number) => "local-" + ms;
      for (const accountWindow of ["seven_day", "30_day"]) {
        const entry = accessBell(eventKind, [{ ...share, accountWindow, observedMs: 1000, remainingPercent: 23, accountReady: true }]);
        const copy = localizedNotice(entry, locale, local)!;
        assert.equal(notificationHref(entry), "/?limits=a%2Fb%26c");
        assert.equal(messages[locale][shareAccessActionKey(entry)], zh ? "调整我的额度" : "Adjust my limit");
        assert.equal(messages[locale][notificationCategoryKey(entry)], zh ? "我的 Share 额度" : "My Share limit");
        assert.match(copy.title!, zh ? /demo-share：你给自己设的额度/ : /demo-share: .*limit you set for yourself/);
        assert.ok(copy.summary!.includes(accountWindow === "seven_day" ? (zh ? "本周" : "weekly") : (zh ? "本期" : "current 30-day")));
        assert.match(copy.summary!, /local-2000.*23%.*local-1000/);
        assert.match(copy.summary!, zh ? /别处和其他人的用量/ : /elsewhere and by other people/);
        assert.match(copy.summary!, low ? /\$80.00.*\$100/ : /马上能继续用|continue right away/);
        assert.doesNotMatch(copy.summary!, /联系主人|owner/i);
        const rental = { ...entry, objectKind: "share_subscription" };
        assert.equal(shareAccessActionKey(rental), "notificationCenter.view");
        assert.equal(notificationHref(rental), "/share-market/?scope=mine&subscriptionId=a%2Fb%26c");
      }
      const unknown = localizedNotice(accessBell(eventKind, [{ ...share, accountWindow: null }]), locale, local)!;
      assert.match(unknown.summary!, zh ? /账号余量暂时读不到/ : /can't be read right now/);
      assert.doesNotMatch(unknown.summary!, /%|马上|right away/);
      const reading = { ...share, accountWindow: "seven_day", observedMs: 1000 };
      const nearFull = accessBell(eventKind, [{ ...reading, remainingPercent: 1 }]);
      assert.match(localizedNotice(nearFull, locale, local)!.summary!, zh ? /还剩约 1%/ : /About 1%/);
      const zero = accessBell(eventKind, [{ ...reading, remainingPercent: 0 }]);
      assert.deepEqual(localizedNotice(zero, locale, local), unknown);
      const total = localizedNotice(accessBell(eventKind, [{ ...share, unit: "tokens", limit: "1000000",
        used: "900000", resetsAtMs: null }]), locale, local)!;
      assert.doesNotMatch(total.summary!, /账号|account|local-|恢复|until/);
      if (low) assert.match(total.summary!, /tokens/);
    }
  }
});

test("an exhausted personal limit only promises immediate use with explicit account readiness", () => {
  const share = { ...legacyQuota, own: true, used: legacyQuota.limit, accountWindow: "seven_day", observedMs: 1000, remainingPercent: 23 };
  for (const flag of [{}, { accountReady: false }, { accountReady: "true" }, { accountReady: 1 }, { accountReady: null }]) {
    const entry = accessBell("share_quota_exhausted", [{ ...share, ...flag }]);
    for (const locale of ["en", "zh-CN"]) {
      const summary = localizedNotice(entry, locale, ms => "local-" + ms)!.summary!;
      assert.match(summary, /23%.*local-1000/);
      assert.match(summary, locale === "zh-CN" ? /需要的话可以调高。/ : /Raise your limit if you need to\./);
      assert.doesNotMatch(summary, /马上|right away/);
    }
  }
});

test("broken manual access payloads never leak contact data or throw in the bell", () => {
  for (const shares of [null, 1, [], [null], ["x"], [{ name:"guest@example.test", id:"guest@example.test" }],
    [{ name:"alpha", id:"a", unit:"picos", used:"bad", limit:"-1", period:"constructor", expiresAtMs: 1e45, resetsAtMs: 1e45 }]]) {
    for (const kind of ["share_access_granted", "share_access_ended", "share_quota_low", "share_quota_exhausted"]) {
      const row = accessBell(kind, shares);
      const result = localizedNotice(row, "zh-CN", () => assert.fail("invalid date"));
      assert.doesNotMatch(JSON.stringify(result), /@|undefined|NaN/);
      assert.doesNotMatch(notificationHref(row), /untrusted|%40/);
    }
  }
});

test("upstream quotas identify the affected Shares and link to the first one in both languages", () => {
  for (const eventKind of ["share_account_low", "share_account_used_up"] as const) {
    const low = eventKind === "share_account_low";
    const notice = { ...item, eventKind, objectKind: "account_quota", payload: {
      shares: [{ name: "Demo A", id: "demo-a" }, { name: "Demo B", id: "demo-b" }],
      window: "seven_day", plan: "ChatGPT Pro 20x", usedPercent: low ? 65 : 100,
      runsOutMs: low ? Date.now() + 86400000 : null, resetsAtMs: Date.now() + 4 * 86400000,
    }};
    assert.ok(MARKET_NOTIFICATION_KINDS.includes(eventKind));
    assert.equal(notificationHref(notice), "/?focusKind=share&focusId=demo-a");
    for (const locale of ["en", "zh-CN"] as const) {
      const copy = localizedNotice(notice, locale);
      assert.equal(copy?.title, messages[locale][`notificationCenter.kind.${eventKind}`]);
      assert.match(copy?.summary || "", /ChatGPT Pro 20x · Demo A, Demo B/);
      assert.match(copy?.summary || "", low ? /65%/ : /100%/);
      assert.match(copy?.summary || "", locale === "en" ? /elsewhere/ : /别处/);
      if (low) assert.match(copy?.summary || "", locale === "en" ? /earlier or later/ : /更早或更晚/);
    }
    assert.equal(localizedNotice({ ...notice, payload: {} }, "en"), null);
  }
});

test("free Share notices use the queued market and price snapshot, with one local action", () => {
  const a = { id: "a", name: "alpha", offerId: "sdo_a", dailyUnits: "12960000", trial: true, marketAvailable: true };
  const b = { id: "b", name: "beta", offerId: "sdo_b", dailyUnits: "43200", trial: false, marketAvailable: true };
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    for (const kind of ["share_free_ended", "share_free_listed"] as const) {
      const listed = kind === "share_free_listed";
      const one = accessBell(kind, [a]);
      const group = accessBell(kind, [a, b]);
      assert.ok(MARKET_NOTIFICATION_KINDS.includes(kind));
      assert.equal(notificationCategoryKey(one), "notificationCenter.category.shareAccess");
      assert.ok(messages[locale][notificationKindKey(kind)]);
      assert.ok(messages[locale][notificationTypeKey(kind)]);
      assert.equal(messages[locale][shareAccessActionKey(one)], listed ? (zh ? "查看" : "View") : (zh ? "看看 Share 市场" : "Open Share market"));
      assert.equal(notificationHref(one), listed ? "/share-market/?offer=sdo_a" : "/share-market/");
      assert.equal(notificationHref(group), "/share-market/");
      const single = localizedNotice(one, locale)!;
      const multiple = localizedNotice(group, locale)!;
      assert.equal(single.title, listed
        ? zh ? "你免费用过的 alpha 开始出租" : "alpha, which you used for free, is now for rent"
        : zh ? "alpha 不再免费开放" : "alpha is no longer free to use");
      assert.equal(single.summary, listed
        ? zh ? "每天 $1.50 起。可以先试用。" : "From $1.50 a day. A trial is available."
        : zh ? "新的请求会被拒绝。Share 市场里有别的可以租。" : "New requests are refused. Other Shares are available to rent.");
      assert.equal(multiple.title, listed
        ? zh ? "你免费用过的 2 份 Share 开始出租" : "2 Shares you used for free are now for rent"
        : zh ? "2 份 Share 不再免费开放" : "2 Shares are no longer free to use");
      assert.match(multiple.summary!, /alpha.*\nbeta/);
      if (listed) {
        assert.match(multiple.summary!, /beta.*\$0\.005/);
        assert.equal(multiple.summary!.split(zh ? "可以先试用。" : "A trial is available.").length, 2);
      } else {
        const empty = localizedNotice(accessBell(kind, [{ ...a, marketAvailable: false }]), locale)!;
        assert.equal(empty.summary, zh ? "新的请求会被拒绝。可以在 Share 市场设个上架提醒。"
          : "New requests are refused. You can set an alert in the Share market.");
      }
    }
  }
});

test("broken free Share snapshots cannot expose a contact or supply a link", () => {
  for (const shares of [null, [], [null], [1], [{ name: "guest@example.test", offerId: "a/b?x", dailyUnits: "NaN" }],
    [{ name: "192.0.2.5", offerId: "guest@example.test", dailyUnits: "12960000", marketAvailable: false }],
    [{ name: "guest@example.test", offerId: "https://untrusted.example", dailyUnits: "9".repeat(1000) }]]) {
    for (const kind of ["share_free_ended", "share_free_listed"]) {
      const row = accessBell(kind, shares);
      assert.equal(notificationHref(row), "/share-market/");
      for (const locale of ["en", "zh-CN"]) {
        assert.doesNotMatch(JSON.stringify(localizedNotice(row, locale)), /@|192\.0|undefined|NaN|untrusted/);
      }
    }
  }
});

test("chat bells name the owner and room once and link only to the installation", () => {
  const reply: UserNotification = { ...item, category: "client", eventKind: "chat_reply", objectKind: "chat_room",
    objectId: "room", payload: { name: "seller", clientLabel: "alpha", count: 1, installationId: "desk/a&b",
      href: "https://untrusted.test", summary: "PRIVATE", body: "PRIVATE" } };
  assert.ok(MARKET_NOTIFICATION_KINDS.includes("chat_reply"));
  assert.equal(notificationHref(reply), "/?chat=desk%2Fa%26b");
  assert.deepEqual(clientNotificationActions(reply), [{ label: "notificationCenter.chatReply.view", href: notificationHref(reply) }]);
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const bundle = zh ? notificationCenterMessagesZh : notificationCenterMessagesEn;
    for (const key of ["notificationCenter.kind.chat_reply", "notificationCenter.chatReply.one",
      "notificationCenter.chatReply.many", "notificationCenter.chatReply.oneUnnamed",
      "notificationCenter.chatReply.manyUnnamed", "notificationCenter.chatReply.view"] as const) {
      assert.equal(messages[locale][key], bundle[key]);
    }
    for (const key of [notificationTypeKey(reply.eventKind), notificationKindKey(reply.eventKind), notificationCategoryKey(reply)]) {
      assert.equal(messages[locale][key], zh ? "聊天室回复" : "Chat replies");
    }
    assert.equal(messages[locale]["notificationCenter.chatReply.view"], zh ? "查看回复" : "View reply");
    const copy = (count: number, clientLabel: unknown) => localizedNotice({ ...reply, payload: { ...reply.payload, count, clientLabel } }, locale);
    assert.deepEqual(copy(1, "alpha"), { title: zh ? "seller 在 alpha 聊天室回复了你" : "seller replied to you in the alpha chat", summary: null });
    assert.deepEqual(copy(5, "alpha"), { title: zh ? "seller 在 alpha 聊天室回复了 5 条" : "seller sent 5 replies in the alpha chat", summary: null });
    assert.equal(copy(1, null)?.title, zh ? "seller 在这个 Client 聊天室回复了你" : "seller replied to you in this Client chat");
    assert.equal(copy(3, "name@example.test")?.title, zh ? "seller 在这个 Client 聊天室回复了 3 条" : "seller sent 3 replies in this Client chat");
    assert.equal(copy(-1, "alpha"), null);
    assert.equal(localizedNotice({ ...reply, payload: { ...reply.payload, name: "private@example.test" } }, locale), null);
  }
  assert.equal(notificationHref({ ...reply, payload: { installationId: "bad@example.test" } }), "/");
});

test("Client presence notices show the supplied impact or stability summary in both languages", () => {
  const payload = { titleZh: "Client 又掉线了", title: "Client offline again",
    summaryZh: "上面没有 Share，不影响买家。", summaryEn: "No buyers are affected." };
  for (const eventKind of ["client_offline", "client_recovered"]) {
    const notice = { ...item, category: "client" as const, eventKind, payload };
    assert.deepEqual(localizedNotice(notice, "zh-CN"), { title: payload.titleZh, summary: payload.summaryZh });
    assert.deepEqual(localizedNotice(notice, "en"), { title: payload.title, summary: payload.summaryEn });
    assert.equal(localizedNotice({ ...notice, payload: { clientLabel: "legacy" } }, "en"), null);
  }
});

test("the bell only trusts a boolean ended flag and never counts or individually marks past rows", () => {
  const { ended: _unused, ...legacy } = item;
  const page = notificationFeed({ unread: 3, items: [legacy,
    { ...item, id: "invalid", ended: "true" }, { ...item, id: "current" }, { ...item, id: "past", ended: true }] });
  assert.deepEqual(page.items.map(row => row.ended), [false, false, false, true]);
  assert.equal(page.items.filter(isNotificationUnread).length, page.unread);
  assert.equal(canMarkNotificationRead(page.items[3], new Set()), false);
  assert.equal(canMarkNotificationRead(page.items[0], new Set()), true);
  const ack = updateNotificationRead(page, "past", item.createdAt);
  assert.equal(ack.unread, 3);
  assert.equal(updateNotificationRead(ack, "past", null).unread, 3);
});

test("the bell pages past ended and read rows until the first effective unread notification", () => {
  const past = ["a", "b"].map(id => ({ ...item, id, ended: true }));
  assert.equal(shouldLoadMoreForUnread(past, "older", 1), true);
  assert.equal(shouldLoadMoreForUnread([...past, item], "older", 2), false);
  assert.equal(shouldLoadMoreForUnread(past, "older", 0), false);
  assert.equal(shouldLoadMoreForUnread(past, null, 1), false);
  assert.equal(shouldLoadMoreForUnread([{ ...item, readAt: item.createdAt }], "older", 1), true);
});

test("both forward pagination and overlapping receipts refresh ended without losing the older tail", () => {
  const old = { ...item, id: "old" };
  const current = notificationFeed({ unread: 2, items: [item, old], nextCursor: "older", readThrough: "first" });
  const fresh = { ...item, ended: true };
  const reply = notificationFeed({ unread: 1, items: [fresh], nextCursor: "join", readThrough: "new" });
  const joined = reconcileNotificationPage(current, reply);
  assert.deepEqual(joined.items, [fresh, old]);
  assert.equal(joined.unread, 1);
  assert.equal(joined.readThrough, "new");
  const last = { ...old, id: "last", ended: true };
  const more = appendNotificationPage(joined, notificationFeed({ items: [item, last], nextCursor: null, unread: 2 }));
  assert.deepEqual(more.items, [item, old, last]);
  assert.equal(more.readThrough, "new");
  assert.equal(more.nextCursor, null);
  assert.equal(more.unread, more.items.filter(isNotificationUnread).length);
});

test("a changed business state cannot keep an older tail with an impossible unread count", () => {
  const head = { ...item, ended: true };
  const old = { ...item, id: "old" };
  const current = notificationFeed({ items: [head, old], unread: 1 });
  const fresh = notificationFeed({ items: [head], nextCursor: head.id, unread: 0 });
  assert.deepEqual(reconcileNotificationPage(current, fresh), fresh);
  const revived = notificationFeed({ items: [head], nextCursor: head.id, unread: 2 });
  assert.deepEqual(reconcileNotificationPage(current, revived), revived);
});

test("past rows keep the order or rental destination without payment, editing or lease actions", () => {
  const past = { ...item, objectId: "a/1", ended: true };
  for (const eventKind of ["client_lease_expiring", "client_price_increase", "client_lease_exit_free",
    "client_lease_changed", "client_workspace_ready", "client_lease_reclaim_scheduled", "client_ai_unreachable"]) {
    const entry = { ...past, eventKind, objectKind: "client_lease",
      payload: eventKind.startsWith("client_lease_") ? { leaseId: "a/1", term: "trial" } : {} };
    assert.equal(clientNotificationActions(entry), null);
    assert.equal(clientLeaseActions(entry), null);
    assert.equal(notificationHref(entry), "/client-market/?view=catalog&scope=mine&recordId=lease%3Aa%2F1");
  }
  for (const eventKind of ["share_daily_down", "share_daily_quota_low", "share_daily_quota_used", "share_daily_renewal", "share_daily_renewal_short"]) {
    const entry = { ...past, eventKind, objectKind: "share_daily",
      payload: { role: "buyer", fit: { dailyUsd: 5 }, overflowLimitUsd: 0, shortfallUnits: "10000000" } };
    assert.equal(hasQuotaFit(entry), false);
    assert.equal(notificationHref(entry), "/share-market/?view=mine&daily=a%2F1");
  }
  for (const objectKind of ["token_price", "token_balance", "token_key"]) {
    for (const payload of [{ subscriptionId: "sub" }, { perDayUnits: "12345678", availableUnits: "0" }]) {
      assert.doesNotMatch(notificationHref({ ...past, objectKind, payload }), /[?&](?:amount|adjust|leaseAction|focus=price|edit)\b/);
    }
  }
  for (const stage of ["opened", "reminder"]) {
    const payload = { stage, role: "provider", claimId: "c/1", shareId: "share 1" };
    assert.equal(notificationHref({ ...past, eventKind: "token_claim", objectKind: "token_order", payload }),
      "/token-market/?view=selling&order=a%2F1");
    assert.equal(notificationHref({ ...past, eventKind: "share_daily_claim", objectKind: "share_daily", payload }),
      "/share-market/?view=selling&focus=share+1&buyer=a%2F1");
    assert.equal(notificationHref({ ...past, eventKind: "share_daily_claim", objectKind: "share_daily",
      payload: { stage, role: "provider", claimId: "c" } }), "/share-market/?view=selling&buyer=a%2F1");
  }
});

test("past notifications form adjacent runs only, preserving order and expansion across a page seam", () => {
  const row = (id: string, ended = true) => ({ ...item, id, ended });
  const rows = [row("a"), row("b"), row("live", false), row("c"), row("d"), row("e", false), row("f")];
  const groups = groupNotifications(rows, new Set());
  assert.deepEqual(groups.map(group => group.items.map(n => n.id)), [["a", "b"], ["live"], ["c", "d"], ["e"], ["f"]]);
  assert.deepEqual(groups.map(group => group.expanded), [false, false, false, false, false]);
  assert.deepEqual(groups.flatMap(group => group.items), rows);
  const seen = new Set([groups[0].id]);
  const extended = groupNotifications([rows[0], rows[1], row("older")], seen);
  assert.equal(extended.length, 1);
  assert.equal(extended[0].expanded, true);
  assert.equal(extended[0].id, groups[0].id);
  assert.deepEqual(extended[0].items.map(n => n.id), ["a", "b", "older"]);
  assert.equal(groupNotifications(rows, seen)[2].expanded, false);
  assert.deepEqual(groupNotifications([], seen), []);
  assert.equal(pastNotificationSummary(["主机 CPU 负载过高", "SSH 路由生命周期不一致", "主机 CPU 负载过高"], "zh-CN"),
    "主机 CPU 负载过高 ×2、SSH 路由生命周期不一致 ×1");
  assert.equal(pastNotificationSummary(["CPU", "SSH", "CPU"], "en"), "CPU ×2, SSH ×1");
});

test("the two account catalogs and the notification center bundle use the same past labels", () => {
  const keys = ["notificationCenter.past", "notificationCenter.pastCount", "notificationCenter.showPast", "notificationCenter.hidePast"] as const;
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const bundle = zh ? notificationCenterMessagesZh : notificationCenterMessagesEn;
    assert.deepEqual(keys.map(key => messages[locale][key]), zh
      ? ["已过去", "{n} 条已过去", "展开 {n} 条已过去的通知", "收起"]
      : ["Past", "{n} past", "Show {n} past notifications", "Hide"]);
    for (const key of keys) assert.equal(messages[locale][key], bundle[key]);
  }
});

test("a credited delivery changes only the buyer's bell notice", () => {
  const p = { ...voucher, role: "buyer", action: "delivered", creditedMinor: 2000 };
  assert.deepEqual(voucherOrderNotice(p, "zh-CN"), { title: "卡密已存入余额", summary: "2 张 $10 卡密" });
  assert.deepEqual(voucherOrderNotice(p, "en"), { title: "Your vouchers were added to your balance", summary: "2 × $10 vouchers" });
  assert.equal(voucherOrderNotice({ ...p, role: "seller" }, "en")?.title, "You delivered the vouchers");
  assert.equal(voucherOrderNotice({ ...p, creditedMinor: 0 }, "zh-CN")?.title, "卡密已到，去兑换");
});

test("quota actions require a verified expansion and the bell uses both Router summaries", () => {
  const href = "/share-market/?view=mine&daily=sds_1";
  for (const eventKind of ["share_daily_quota_low", "share_daily_quota_used"]) {
    const quota = { ...item, eventKind, objectKind: "share_daily", objectId: "sds_1" };
    for (const facts of [{}, { canAdd: false }, { canAdd: true }, { canAdd: true, overflowLimitUsd: 5 }, { canAdd: false, overflowLimitUsd: 0 }]) {
      const payload = { ...facts, role: "buyer", titleZh: "额度", title: "Quota", summaryZh: "额度提醒。", summaryEn: "Quota notice." };
      const row = { ...quota, payload };
      assert.equal(localizedNotice(row, "zh-CN")?.summary, payload.summaryZh);
      assert.equal(localizedNotice(row, "en")?.summary, payload.summaryEn);
      assert.equal(notificationHref(row), facts.canAdd && !facts.overflowLimitUsd ? href + "&adjust=1" : href);
      assert.equal(notificationHref({ ...row, ended: true }), href);
    }
  }
});

test("a paused or unknown rental switch only removes shopping actions for renters", () => {
  for (const eventKind of ["client_lease_expiring", "client_price_increase", "client_lease_changed",
    "client_lease_exit_free", "client_termination_settled"]) {
    const base = { ...item, eventKind, objectKind: "client_lease",
      payload: { role: "buyer", leaseId: "lease", term: "monthly" } };
    const actions = (rentalsPaused: boolean | null) => clientLeaseActions({ ...base,
      payload: { ...base.payload, rentalsPaused } })!;
    assert.equal(clientLeaseActions({ ...base, ended: true, payload: { ...base.payload, rentalsPaused: null } }), null);
    const all = actions(false);
    assert.equal(all.at(-1)?.href, "/client-market/?view=catalog&scope=all");
    for (const pause of [true, null]) {
      assert.deepEqual(actions(pause), all.slice(0, -1));
      assert.ok(actions(pause).length);
    }
  }
});

test("paused trials and changed approval stock keep the market and original target links", () => {
  const trial = { ...item, objectKind: "share_daily", eventKind: "share_daily_ended",
    payload: { trial: true, rentalsPaused: true, minDailyUsd: 15, offerId: "gone" } };
  assert.deepEqual(shareTrialAction(trial), { href: "/share-market/", zh: "打开 Share 市场", en: "Open Share market" });
  assert.equal(notificationHref(trial), "/share-market/");
  for (const canRent of [true, false, null]) {
    const payload = { canRent, opened: true, targetKind: "share_daily_pool", targetId: "group", productKind: "share",
      titleZh: "租用申请已批准", title: "Market access approved", summaryZh: "卖家已开放租用。", summaryEn: "The seller has opened rentals." };
    const row = { ...item, objectKind: "market_access_request", eventKind: "market_access_approved", payload };
    assert.equal(localizedNotice(row, "zh-CN")?.summary, payload.summaryZh);
    assert.equal(localizedNotice(row, "en")?.summary, payload.summaryEn);
    assert.equal(notificationHref(row), "/share-market/?view=pools&pool=group");
  }
});

test("a rental pause hides an earlier free listing's trial and opens the market", () => {
  const row = { ...item, eventKind: "share_free_listed", objectKind: "share_access",
    payload: { rentalsPaused: true, shares: [{ id: "a", name: "alpha", trial: true, offerId: "sdo_a", dailyUnits: "12960000" }] } };
  assert.equal(localizedNotice(row, "zh-CN")?.summary, "现在暂停了新的租用。");
  assert.equal(localizedNotice(row, "en")?.summary, "New rentals are paused right now.");
  assert.equal(notificationHref(row), "/share-market/");
});

test("unverified Token market actions have view links only", () => {
  const payload = { tokenActions: false, availableUnits: "0" };
  for (const objectKind of ["token_price", "token_key"]) {
    const row = { ...item, objectKind, eventKind: objectKind === "token_key" ? "token_key_limit_used" : "token_price_blocked", payload };
    assert.equal(notificationHref(row), "/token-market/?view=keys");
    assert.equal(notificationHref({ ...row, payload: { ...payload, subscriptionId: "sds_1" } }), "/share-market/?view=mine&daily=sds_1");
  }
  assert.equal(notificationHref({ ...item, objectKind: "token_balance", eventKind: "token_balance_low", payload }), "/account/wallet/");
});
