import assert from "node:assert/strict";
import test from "node:test";
import type { ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { messages } from "@/lib/i18n-all";
import { MarketNotificationPreferenceRows } from "./market-notification-preferences";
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
