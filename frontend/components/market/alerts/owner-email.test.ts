import assert from "node:assert/strict";
import test from "node:test";
import { ownerAlertEmailHint, ownerAlertEmailWorks } from "../../../lib/alerting";
import "../../../lib/i18n-all";
import { settingsMessagesEn, settingsMessagesZh } from "../../../lib/settings-messages";

const mail = { enabled: true, configured: true, down: false, count: 1, first: "o***@example.com", issues: [] };

for (const locale of ["zh-CN", "en"] as const) {
  test(`platform email warnings reflect push availability and take priority over recipients in ${locale}`, () => {
    const zh = locale === "zh-CN";
    const down = { ...mail, down: true };
    assert.equal(ownerAlertEmailWorks(mail), true);
    assert.equal(ownerAlertEmailWorks(down), false);
    const noPush = ownerAlertEmailHint(down, locale, false);
    assert.deepEqual(noPush, {
      warning: true,
      text: zh
        ? "平台邮件现在发不出去，严重告警只能进站看到。请先修好邮件，或开启 Telegram 或 Bark。"
        : "Platform email is failing, so urgent alerts are only visible on the site. Fix email, or turn on Telegram or Bark.",
    });
    assert.deepEqual(ownerAlertEmailHint(down, locale, true), {
      warning: true,
      text: zh
        ? "平台邮件现在发不出去。Telegram 和 Bark 没送到时，严重告警只能进站看到。"
        : "Platform email is failing. If Telegram and Bark do not deliver, urgent alerts are only visible on the site.",
    });
    assert.deepEqual(ownerAlertEmailHint({ ...down, first: null, count: 0 }, locale, false), noPush);
    for (const off of [{ configured: false }, { enabled: false }]) {
      assert.deepEqual(ownerAlertEmailHint({ ...down, ...off }, locale, false), ownerAlertEmailHint({ ...mail, ...off }, locale, false));
    }
  });

  test(`operator email guidance reflects channel availability in ${locale}`, () => {
    const zh = locale === "zh-CN";
    for (const [state, warning, expected] of [
      [mail, false, zh ? "约 10 分钟后发到 o***@example.com" : "o***@example.com after about 10 minutes"],
      [{ ...mail, count: 3 }, false, zh ? "o***@example.com 等 3 人" : "o***@example.com and 2 others"],
      [{ ...mail, configured: false }, true, zh ? "严重告警只能进站看到" : "only visible on the site"],
      [{ ...mail, first: null, count: 0 }, true, zh ? "邮件没有收件人" : "no recipient"],
      [{ ...mail, issues: ["b***@example.com"] }, true, zh ? "b***@example.com 最近收不到邮件" : "b***@example.com did not arrive"],
      [{ ...mail, enabled: false }, true, zh ? "告警已关闭" : "alerts are off"],
    ] as const) {
      const hint = ownerAlertEmailHint(state, locale, false);
      assert.equal(hint.warning, warning);
      assert.ok(hint.text.includes(expected));
      assert.ok(!hint.text.includes("。 "));
    }
    const fallback = ownerAlertEmailHint({ ...mail, configured: false }, locale, true);
    assert.ok(fallback.text.includes(zh ? "没送到时" : "If Telegram and Bark fail"));
  });
}

test("both operator channels describe their actual default level", () => {
  for (const channel of ["TELEGRAM", "BARK"] as const) {
    const key = `settings.field.TOKENSWITCH_ROUTER_ALERT_${channel}_MIN_SEVERITY.description` as const;
    assert.ok(settingsMessagesZh[key].includes("默认 attention。"));
    assert.ok(settingsMessagesEn[key].includes("Default attention."));
  }
});
