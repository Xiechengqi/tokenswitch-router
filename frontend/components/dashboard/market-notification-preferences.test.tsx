import assert from "node:assert/strict";
import test from "node:test";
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
