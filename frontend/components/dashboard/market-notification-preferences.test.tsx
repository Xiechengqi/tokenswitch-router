import assert from "node:assert/strict";
import test from "node:test";
import type { ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, type AppLocale } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import type { MarketNotificationPreference as Preference } from "@/lib/market-wallet-api";
import { marketWalletMessagesEn, marketWalletMessagesZh } from "@/lib/market-wallet-messages";
import { groupPreferences, groupState, preferenceUpdates, savePreferences } from "@/lib/notification-preferences";
import { MarketNotificationPreferencePanel, MarketNotificationPreferenceRows } from "./market-notification-preferences";
import { EmailIssueNotice, TelegramBindingNotice } from "./notification-channel-notices";
import type { MessageKey } from "@/lib/i18n";

test("delivery warnings explain the issue in both languages and disappear on recovery", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const zh = locale === "zh-CN";
    const t = (key: MessageKey) => messages[locale][key];
    const email = (code: "bounced" | "suppressed" | "complained" | null, sent = false) => renderToStaticMarkup(
      <EmailIssueNotice issue={code && { code, at: "2026-12-29T00:00:00Z" }}
        showBindLink={!sent} sent={sent} testButton={<button>{t("account.notifications.emailTest")}</button>} t={t} />,
    );
    assert.equal(email(null), "");
    for (const [code, en, cn] of [
      ["bounced", "Check if your inbox is full", "请检查邮箱是否已满或已停用。"],
      ["suppressed", "Ask the site owner to unblock it", "请联系站长解除。"],
      ["complained", "Move it out of spam", "请把它移出垃圾箱。"],
    ] as const) {
      const html = email(code);
      assert.ok(html.includes(zh ? cn : en));
      assert.ok(html.includes(zh ? "修好之前，请看站内铃铛。" : "check the notification bell"));
      assert.ok(html.includes(zh ? "发测试邮件" : "Send test email"));
      assert.match(html, /href="#notify-telegram"/);
    }
    const sent = email("bounced", true);
    assert.doesNotMatch(sent, /#notify-telegram/);
    assert.ok(sent.includes(zh ? "已发送。送达后提示会自动消失。" : "This notice will disappear when the email arrives."));
    const telegram = (state: string) => renderToStaticMarkup(<TelegramBindingNotice state={state} t={t} />);
    assert.ok(telegram("invalid").includes(zh ? "上次绑定已失效，请重新绑定。" : "Link your account again."));
    assert.equal(telegram("ready"), "");
    assert.equal(telegram("unbound"), "");
  }
});

test("platform email failure takes priority and offers a test only to administrators", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const zh = locale === "zh-CN";
    const t = (key: MessageKey) => messages[locale][key];
    const render = (props: Partial<ComponentProps<typeof EmailIssueNotice>> = {}) => renderToStaticMarkup(
      <EmailIssueNotice issue={null} emailDown showBindLink={false} sent={false}
        testButton={<button>{t("account.notifications.emailTest")}</button>} t={t} {...props} />,
    );
    const selected = render({ botReady: true, telegramSelected: true });
    assert.ok(selected.includes(zh
      ? "本站邮件暂时发不出去。钱包、租用、交易和 Client 状态通知照常发到 Telegram。"
      : "We can’t send email right now. Wallet, rental, transaction and Client status notices still go to Telegram."));
    const available = render({ botReady: true, showBindLink: true });
    assert.ok(available.includes(zh
      ? "本站邮件暂时发不出去。请看右上角的铃铛，或改用 Telegram 接收。"
      : "We can’t send email right now. Check the bell at the top right, or switch to Telegram."));
    assert.match(available, /href="#notify-telegram"/);
    assert.doesNotMatch(render({ botReady: true }), /#notify-telegram/);
    const unavailable = render({ botReady: false, showBindLink: true, isAdmin: false });
    assert.ok(unavailable.includes(zh
      ? "本站邮件暂时发不出去。这段时间的通知请看右上角的铃铛。"
      : "We can’t send email right now. Check the bell at the top right for new notices."));
    assert.doesNotMatch(unavailable, /#notify-telegram/);
    assert.equal(render({ telegramSelected: true, botReady: false }), unavailable);
    assert.doesNotMatch(selected + available + unavailable, /<button/);
    const issue = { code: "bounced", at: "2026-12-29T00:00:00Z" } as const;
    assert.equal(render({ issue }), unavailable);
    assert.ok(render({ isAdmin: true }).includes(`<button>${t("account.notifications.emailTest")}</button>`));
    const sent = render({ isAdmin: true, sent: true, issue });
    assert.equal(sent.match(/role="status"/g)?.length, 1);
    assert.ok(sent.includes(zh ? "已提交。发出去后，这条提示会自动消失。" : "Submitted. This message goes away once the email is sent."));
    assert.equal(render({ emailDown: false, isAdmin: true, sent: true }), "");
    assert.ok(render({ emailDown: false, issue, isAdmin: false }).includes(t("account.notifications.emailTest")));
  }
});

test("in-app-only preferences have a label and no switch in either language", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const row = (eventKind: string, inAppOnly: boolean, mandatory = false) => renderToStaticMarkup(
      <MarketNotificationPreferenceRows
        items={[{ eventKind, enabled: true, inAppOnly, mandatory }]}
        t={(key) => messages[locale][key]}
        savingKind={null}
        toggle={() => assert.fail("Unexpected preference change")}
      />,
    );
    for (const event of ["share_daily_started", "share_daily_sold"]) {
      const html = row(event, true);
      assert.ok(html.includes(locale === "en" ? "In the bell only" : "只在站内"));
      assert.doesNotMatch(html, /<input|role="switch"|<label/);
    }
    assert.match(row("share_daily_failed", false), /role="switch"/);
    assert.match(row("share_daily_private_use", false, true), /disabled/);
  }
});

function preference(eventKind: string, enabled = true): Preference {
  return { eventKind, enabled, mandatory: false, inAppOnly: false };
}

// The preferences response, independent of the UI's group definitions.
const optional = [
  "market_access_requested", "market_access_approved", "market_access_rejected", "market_alert_matched", "chat_reply",
  "share_access_granted", "share_access_ended",
  "client_console_down", "share_account_failed", "market_sold", "seller_income_week", "market_maintenance", "share_daily_listing_idle", "share_daily_ending", "share_daily_order_failed", "share_daily_order_waiting",
  "share_daily_failed", "share_daily_renewal", "share_daily_paused", "share_daily_ended",
  "share_daily_declined", "share_daily_exit_available", "share_daily_refunded", "share_daily_down",
  "share_daily_back", "share_daily_quota_low", "share_daily_quota_used", "share_daily_self_use",
  "share_pool_reached", "share_pool_bound", "share_pool_failed", "client_lease_down",
  "client_lease_back", "client_lease_exit_free", "client_lease_changed", "client_price_changed",
  "client_ai_unreachable", "wallet_low_runway", "share_quota_low", "share_quota_exhausted",
  "renewal_upcoming_shortfall", "token_offer_changed", "token_listing_stopped", "token_listing_resumed",
  "token_source_expiring", "token_source_verified", "token_source_declined", "token_balance_low",
  "token_balance_out", "token_key_limit_low", "token_key_limit_used", "token_price_blocked", "token_price_up",
  "share_account_low", "share_account_used_up",
].map((kind) => preference(kind));
const mandatory = [
  "token_claim", "token_restricted", "token_released", "token_dismissed",
  "token_refunded", "token_matured", "token_unlist_failed", "share_daily_changed", "share_listing_expiring",
  "share_daily_renewal_short", "share_daily_claim", "share_daily_private_use", "voucher_order_updated",
  "voucher_card_redeemed", "voucher_seller_changed", "wallet_transfer_return_requested", "wallet_transfer_return_resolved",
  "wallet_passkey_registered", "wallet_passkey_recovery", "share_termination_updated", "client_price_increase",
  "client_lease_expiring", "client_termination_claim", "client_termination_settled", "commission_policy_changed",
  "finance_hold", "wallet_transfer_sent", "wallet_transfer_received", "wallet_transfer_pending",
  "wallet_transfer_cancelled", "topup_credited_received", "topup_refunded", "topup_duplicate_payment",
  "topup_credited", "topup_review_required", "topup_payment_not_found", "topup_reversed",
  "contract_suspended", "service_status_summary", "contract_resumed", "contract_terminating_soon",
  "contract_terminated", "dispute_resolved", "earnings_held", "earnings_released",
  "usage_high", "secret_exposed", "login_password_changed", "login_new_device",
].map((kind) => ({ ...preference(kind), mandatory: true }));
const inAppOnly = ["share_daily_started", "share_daily_sold"].map((kind) => ({ ...preference(kind), inAppOnly: true }));
const accountOk = { ...preference("share_account_ok"), inAppOnly: true };
const consoleBack = { ...preference("client_console_back"), inAppOnly: true };
const all = [...inAppOnly, ...optional, ...mandatory, accountOk, consoleBack];

test("console failure keeps its bell and recovery has no external switch", () => {
  const down = preference("client_console_down");
  const { groups, always } = groupPreferences([down, consoleBack]);
  assert.deepEqual(always, []);
  assert.deepEqual(groups.map(g => g.id), ["outage"]);
  assert.deepEqual(groups[0].items, [down]);
  assert.deepEqual(groups[0].locked, [consoleBack]);
  assert.equal(groups[0].mixed, true);
  assert.deepEqual(preferenceUpdates([down, consoleBack]), [{ eventKind: "client_console_down", enabled: false }]);
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const html = renderPanel(locale, [down, consoleBack]);
    assert.equal(html.match(/role="switch"/g)?.length, 2);
    assert.ok(html.includes(zh ? "Client 控制台打不开" : "Client console unreachable"));
    assert.ok(html.includes(zh ? "Client 控制台已恢复" : "Client console is back"));
    assert.ok(html.includes(zh ? "只在站内" : "In the bell only"));
    const wallet = zh ? marketWalletMessagesZh : marketWalletMessagesEn;
    for (const key of ["marketNotifications.kind.client_console_down", "marketNotifications.kind.client_console_back",
      "marketNotifications.group.outage.description", "marketNotifications.outageBell"] as const) {
      assert.equal(wallet[key], messages[locale][key]);
    }
    assert.ok(html.includes(zh ? "Share 和 Client 停服、控制台打不开、上游账号登录失效、恢复、计划维护，以及中断退款。"
      : "Share and Client outages, unreachable consoles, expired upstream sign-ins, recovery, planned maintenance and downtime refunds."));
  }
});

test("account failure has one external switch and recovery is bell-only in the outage group", () => {
  const failed = preference("share_account_failed");
  const { groups, always } = groupPreferences([failed, accountOk]);
  assert.deepEqual(groups.map((g) => g.id), ["outage"]);
  assert.deepEqual(groups[0].items, [failed]);
  assert.deepEqual(groups[0].locked, [accountOk]);
  assert.deepEqual(always, []);
  assert.deepEqual(preferenceUpdates([failed, accountOk]), [{ eventKind: "share_account_failed", enabled: false }]);
  for (const locale of ["zh-CN", "en"] as const) {
    const html = renderPanel(locale, [failed, accountOk]);
    assert.equal(html.match(/role="switch"/g)?.length, 2);
    assert.ok(html.includes(locale === "zh-CN" ? "上游账号登录失效" : "Upstream account sign-in expired"));
    assert.ok(html.includes(locale === "zh-CN" ? "上游账号已恢复" : "Upstream account works again"));
    assert.ok(html.includes(locale === "zh-CN" ? "只在站内" : "In the bell only"));
    assert.ok(html.includes(locale === "zh-CN" ? "关闭后不再发邮件和 Telegram。" : "Turning this group off stops email and Telegram."));
  }
});

test("the nine groups contain all 55 switches once and keep locked rows separate", () => {
  const { groups, always } = groupPreferences(all);
  assert.deepEqual(groups.map(({ id, items }) => [id, items.length]), [
    ["outage", 9], ["sales", 6], ["usage", 6], ["balance", 6], ["subscriptions", 11],
    ["client", 3], ["token_price", 2], ["listing", 7], ["requests", 5],
  ]);
  const kinds = (items: Preference[]) => items.map((item) => item.eventKind).sort();
  assert.deepEqual(kinds(groups.flatMap((g) => g.items)), kinds(optional));
  assert.deepEqual(groups.filter((g) => !g.bell).map((g) => g.id), ["outage", "sales"]);
  assert.deepEqual(always, [...mandatory, ...inAppOnly]);
  assert.deepEqual(preferenceUpdates(always), []);
});

test("the account and Share expiry reminder is a bilingual sales switch", () => {
  const reminder = preference("share_daily_ending");
  const { groups } = groupPreferences([reminder]);
  assert.equal(groups[0].id, "sales");
  assert.deepEqual(groups[0].items, [reminder]);
  assert.ok(renderPanel("zh-CN", [reminder]).includes("账号或 Share 3 天内到期，还有买家没用完"));
  assert.ok(renderPanel("en", [reminder]).includes("Account or Share ending within 3 days while buyers are still covered"));
});

test("offline listing deadlines are always on and describe both warnings", () => {
  const reminder = mandatory.find(p => p.eventKind === "share_listing_expiring")!;
  const { groups, always } = groupPreferences([reminder]);
  assert.deepEqual(groups, []);
  assert.deepEqual(always, [reminder]);
  assert.deepEqual(preferenceUpdates(always), []);
  for (const locale of ["zh-CN", "en"] as const) {
    const html = renderPanel(locale, always);
    assert.ok(html.includes(locale === "zh-CN" ? "挂售下架前 72 小时和 24 小时提醒" : "72 and 24 hours before listings are removed"));
    assert.match(html, /disabled/);
    assert.doesNotMatch(html, /role="switch"/);
  }
});

test("waiting orders have a bilingual seller switch among the 55 optional notices", () => {
  const reminder = preference("share_daily_order_waiting");
  const { groups } = groupPreferences([reminder]);
  assert.equal(groups[0].id, "sales");
  assert.equal(groups[0].bell, false);
  assert.deepEqual(groups[0].items, [reminder]);
  for (const locale of ["zh-CN", "en"] as const) {
    const html = renderPanel(locale, optional);
    assert.equal(html.match(/role="switch"/g)?.length, 9 + 55);
    assert.ok(html.includes(locale === "zh-CN" ? "有订单在等你恢复" : "Orders are waiting for your Share"));
  }
});

test("failed orders are one of 55 optional switches and belong to seller notices in both languages", () => {
  const reminder = preference("share_daily_order_failed");
  const { groups } = groupPreferences(optional);
  assert.equal(groups.flatMap((g) => g.items).length, 55);
  const sales = groups.find((g) => g.id === "sales")!;
  assert.equal(sales.bell, false);
  assert.ok(sales.items.some((item) => item.eventKind === reminder.eventKind));
  assert.ok(renderPanel("zh-CN", [reminder]).includes("有一笔订单没开通"));
  assert.ok(renderPanel("en", [reminder]).includes("An order could not be activated"));
});

test("only returned switches appear and unknown switches come last", () => {
  const unseen = preference("future_notice");
  const price = preference("token_price_up");
  const locked = { ...preference("share_daily_down"), mandatory: true };
  const { groups, always } = groupPreferences([unseen, locked, price]);
  assert.deepEqual(groups.map(({ id, items }) => [id, items]), [["token_price", [price]], ["other", [unseen]]]);
  assert.deepEqual(always, [locked]);
});

test("a partially enabled group is on and only enabled entries need to change", () => {
  const first = "token_price_blocked";
  const second = "token_price_up";
  const on = [preference(first), preference(second)];
  const mixed = [preference(first, false), preference(second)];
  const off = [preference(first, false), preference(second, false)];
  assert.deepEqual(groupState(on), { enabled: true, off: 0 });
  assert.deepEqual(groupState(mixed), { enabled: true, off: 1 });
  assert.deepEqual(groupState(off), { enabled: false, off: 2 });
  assert.deepEqual(preferenceUpdates(on), [first, second].map((eventKind) => ({ eventKind, enabled: false })));
  assert.deepEqual(preferenceUpdates(mixed), [{ eventKind: second, enabled: false }]);
  assert.deepEqual(preferenceUpdates(off), [first, second].map((eventKind) => ({ eventKind, enabled: true })));
});

test("one failed batch restores the mixed group and a single switch uses the full server response", async () => {
  const group = [preference("market_sold"), preference("seller_income_week", false), preference("share_daily_listing_idle")];
  const other = preference("token_price_up");
  const before = [...group, other];
  let current = before;
  const show = (items: Preference[]) => { current = items; };
  let calls = 0;
  await assert.rejects(savePreferences(before, group, show, async (updates) => {
    calls++;
    assert.deepEqual(updates, [
      { eventKind: "market_sold", enabled: false },
      { eventKind: "share_daily_listing_idle", enabled: false },
    ]);
    assert.deepEqual(current.map((item) => item.enabled), [false, false, false, true]);
    throw new Error("Save failed");
  }), /Save failed/);
  assert.equal(calls, 1);
  assert.deepEqual(current.map((item) => item.enabled), [true, false, true, true]);
  const saved = [...group.map((item) => ({ ...item, enabled: true })), { ...other, enabled: false }];
  await savePreferences(current, [group[1]], show, async (updates) => {
    assert.deepEqual(updates, [{ eventKind: "seller_income_week", enabled: true }]);
    return saved;
  });
  assert.deepEqual(current, saved);
});

function renderPanel(locale: AppLocale, items: Preference[], savingKind: string | null = null, error = "") {
  return renderToStaticMarkup(
    <MarketNotificationPreferencePanel
      items={items} savingKind={savingKind} error={error} status=""
      t={(key, values) => interpolate(messages[locale][key], values)}
      toggle={() => assert.fail("Unexpected preference change")}
    />,
  );
}

test("both locales explain the two bell behaviors and show every preference under collapsed headings", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const zh = locale === "zh-CN";
    const html = renderPanel(locale, all);
    assert.equal(html.match(/aria-expanded="false"/g)?.length, 10);
    assert.equal(html.match(/role="switch"/g)?.length, 9 + 55);
    for (const button of html.match(/<button[^>]*>.*?<\/button>/g) ?? []) {
      assert.doesNotMatch(button, /<input/);
      const id = button.match(/aria-controls="([^"]+)"/)?.[1];
      assert.ok(id && html.includes(`id="${id}" hidden=""`));
    }
    for (const { eventKind } of optional) assert.ok(html.includes(`id="market-notification-pref-${eventKind}"`));
    assert.ok(html.includes(zh ? "关闭后不再发邮件和 Telegram，铃铛里还会有。" : "Turning one off stops email and Telegram. It still appears in the bell."));
    const exception = zh ? "关闭后铃铛里也没有。" : "Turning it off removes it from the bell too.";
    assert.equal(html.split(exception).length - 1, 1);
    const sales = messages[locale]["marketNotifications.group.sales.description"];
    assert.ok(html.includes(sales + (zh ? "" : " ") + exception));
    const description = messages[locale]["marketNotifications.group.outage.description"];
    const outageBell = zh
      ? "{description}关闭后不再发邮件和 Telegram。账号失效、控制台打不开和它们的恢复还会留在铃铛里，其他的铃铛里也没有。"
      : "{description} Turning this group off stops email and Telegram. Account failures, unreachable consoles and their recoveries stay in the bell; the others do not.";
    const wallet = zh ? marketWalletMessagesZh : marketWalletMessagesEn;
    assert.equal(wallet["marketNotifications.outageBell"], outageBell);
    assert.ok(html.includes(outageBell.replace("{description}", description)));
    const outage = html.split('id="market-notification-group-outage"')[1].split("<ul")[0];
    assert.ok(outage.includes(zh ? "关掉停服，就收不到对应的恢复；计划维护里也不再列出它。"
      : "Turning off an outage notice also stops its recovery notice, and planned maintenance no longer lists it."));
    assert.ok(html.replace(/<[^>]+>/g, "").includes(zh ? "始终会收到51" : "Always on51"));
    const locked = html.split('id="market-notification-group-always"')[1];
    assert.ok(locked.split("<ul")[0].includes(messages[locale]["marketNotifications.mandatoryNote"]));
    assert.doesNotMatch(locked, /role="switch"/);
    const rows = locked.match(/<li\b.*?<\/li>/g) ?? [];
    assert.equal(rows.length, 51);
    mandatory.forEach(({ eventKind }, index) => {
      assert.ok(rows[index].includes(`id="market-notification-pref-${eventKind}"`));
      assert.match(rows[index], /disabled/);
    });
    assert.ok(locked.includes(zh ? "付款已退回" : "Payment returned"));
    assert.ok(rows[49].includes(zh ? "Share 额度已开通" : "Share quota is ready"));
    assert.ok(rows[50].includes(zh ? "卖出一份 Share 额度" : "Share quota sold"));
    for (const row of rows.slice(49)) assert.ok(row.includes(zh ? "只在站内" : "In the bell only"));
  }
});

test("group controls reflect mixed, all-on, all-off and saving states in both languages", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const zh = locale === "zh-CN";
    const price = zh ? "Token 价格" : "Token prices";
    const partial = zh ? "已关 1 种，共 2 种" : "1 of 2 off";
    for (const [a, b] of [[true, true], [true, false], [false, false]]) {
      const items = [preference("token_price_blocked", a), preference("token_price_up", b)];
      const html = renderPanel(locale, items);
      const control = html.match(/<input[^>]+>/g)?.find((tag) => tag.includes(`aria-label="${price}"`));
      assert.ok(control?.includes(`aria-checked="${a || b}"`));
      assert.equal(html.includes(partial), a !== b);
    }
    const extra = renderPanel(locale, [preference("future_notice")]);
    assert.ok(extra.includes(zh ? 'aria-label="其他"' : 'aria-label="Other"'));
    assert.ok(extra.includes('id="market-notification-pref-future_notice"'));
    const saving = renderPanel(locale, optional, "token_price_up");
    const switches = saving.match(/<input\b[^>]*>/g) ?? [];
    assert.equal(switches.length, 9 + 55);
    for (const control of switches) assert.match(control, /aria-disabled="true"/);
    // A natively disabled control would lose keyboard focus in the middle of a save.
    assert.doesNotMatch(saving, / disabled=""/);
    assert.match(renderPanel(locale, optional, null, "Save failed"), /role="alert"[^>]*>Save failed/);
  }
});

test("Share access switches join subscriptions and quota switches stay under usage", () => {
  const access = [preference("share_access_granted"), preference("share_access_ended")];
  const quota = [preference("share_quota_low"), preference("share_quota_exhausted")];
  const { groups, always } = groupPreferences([...access, ...quota]);
  assert.deepEqual(always, []);
  assert.deepEqual(groups.map(g => [g.id, g.bell, g.items]), [["usage", true, quota], ["subscriptions", true, access]]);
  assert.deepEqual(preferenceUpdates(access), access.map(({eventKind}) => ({eventKind, enabled:false})));
  for (const locale of ["en", "zh-CN"] as const) {
    const zh = locale === "zh-CN";
    const html = renderPanel(locale, access);
    assert.equal(html.match(/role="switch"/g)?.length, 3);
    assert.ok(html.includes(zh ? "Share 使用权限和订阅" : "Share access and subscriptions"));
    assert.ok(html.includes(zh ? "开通或停用使用权限" : "Access granted or ended"));
    const wallet = zh ? marketWalletMessagesZh : marketWalletMessagesEn;
    for (const key of ["marketNotifications.group.subscriptions", "marketNotifications.group.subscriptions.description",
      "marketNotifications.kind.share_access_granted", "marketNotifications.kind.share_access_ended"] as const) {
      assert.equal(wallet[key], messages[locale][key]);
      assert.ok(html.includes(wallet[key]));
    }
  }
});

test("free Share notices follow subscriptions without adding switches", () => {
  const free = ["share_free_ended", "share_free_listed"].map(kind => preference(kind));
  const { groups } = groupPreferences(free);
  assert.deepEqual(groups.map(g => [g.id, g.bell, g.items]), [["subscriptions", true, free]]);
  assert.deepEqual(preferenceUpdates(groups[0].items), free.map(({ eventKind }) => ({ eventKind, enabled: false })));
  for (const locale of ["zh-CN", "en"] as const) {
    const html = renderPanel(locale, [...all, ...free]);
    assert.equal(html.match(/role="switch"/g)?.length, 9 + 55);
    assert.doesNotMatch(html, /market-notification-pref-share_free/);
    assert.ok(html.includes(locale === "en" ? "free Shares closing or going up for rent" : "免费 Share 关闭或开始出租"));
    const wallet = locale === "en" ? marketWalletMessagesEn : marketWalletMessagesZh;
    for (const key of ["marketNotifications.kind.share_free_ended", "marketNotifications.kind.share_free_listed"] as const) {
      assert.equal(messages[locale][key], wallet[key]);
    }
  }
});

test("chat replies have one optional switch in requests and retain the bell", () => {
  const chat = preference("chat_reply");
  const { groups } = groupPreferences(all);
  const request = groups.find(group => group.id === "requests")!;
  assert.ok(request.bell);
  assert.deepEqual(groups.flatMap(g => g.items).filter(p => p.eventKind === "chat_reply"), [chat]);
  assert.ok(request.items.some(p => p.eventKind === "chat_reply"));
  assert.deepEqual(preferenceUpdates([chat]), [{ eventKind: "chat_reply", enabled: false }]);
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const html = renderPanel(locale, all);
    assert.equal(html.split('id="market-notification-pref-chat_reply"').length - 1, 1);
    assert.ok(html.includes(zh ? "申请、到货和聊天回复" : "Requests, stock alerts and chat replies"));
    assert.ok(html.includes(zh ? "房主回复了你的聊天" : "the owner replies to your chat"));
    const wallet = zh ? marketWalletMessagesZh : marketWalletMessagesEn;
    for (const key of ["marketNotifications.group.requests", "marketNotifications.group.requests.description",
      "marketNotifications.kind.chat_reply"] as const) assert.equal(wallet[key], messages[locale][key]);
  }
});
