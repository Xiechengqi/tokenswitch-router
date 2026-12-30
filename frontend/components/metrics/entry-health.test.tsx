import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { retiredAlertLabel, type OwnerAlertEmail } from "@/lib/alerting";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { RouterEntry, RouterPeer } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { OffsiteAlertNotice, OtherRouters, PublicEntries } from "./entry-health";

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const time = 1_767_225_600;
  test(`other Routers show setup, check results and the first failure in ${locale}`, () => {
    const empty = renderToStaticMarkup(<OtherRouters peers={[]} locale={locale} t={t} />);
    assert.match(empty, zh ? /Router 整个停了，自己发不出告警/ : /A Router that stops cannot send alerts/);
    assert.ok(empty.includes('href="/settings/?section=operator_alerts"'));
    assert.ok(empty.includes(zh ? "去设置" : "Go to settings"));
    assert.doesNotMatch(empty, /<h3|<dl/);
    const address = `https://${"a".repeat(60)}.example.com:8443`;
    const render = (changes: Partial<RouterPeer>) => renderToStaticMarkup(
      <OtherRouters peers={[{
        address, checkedAt: time, lastSuccessAt: time, since: null, unknown: false, skipped: false, ...changes,
      }]} locale={locale} t={t} />,
    );
    const since = time - 180;
    const failed = render({ reason: "http", httpStatus: 502, since });
    for (const [html, text] of [
      [render({}), zh ? "正常" : "Healthy"],
      [failed, zh ? "打不开 · 代理返回 HTTP 502" : "Unreachable · Proxy returned HTTP 502"],
      [render({ reason: "connect", unknown: true }), zh ? "这台 Router 自己也连不上外网，暂时没法判断" : "This Router cannot reach the internet either"],
      [render({ reason: "dns", lastSuccessAt: null }), zh ? "还没连上过，请检查地址" : "No successful check yet. Check the address."],
    ]) {
      assert.ok(html.includes(zh ? "其他 Router" : "Other Routers"));
      assert.ok(html.includes(address) && html.includes("overflow-wrap:anywhere"));
      assert.ok(html.includes(text) && html.includes(formatDateTime(time * 1000, locale)));
      assert.doesNotMatch(html, /metrics\.peer|router_peer_down|wrong_server|watch_removed/);
    }
    assert.ok(failed.includes(formatDateTime(since * 1000, locale)));
    assert.ok(render({ skipped: true, checkedAt: null }).includes(zh ? "已跳过检查" : "Check skipped"));
    const removed = retiredAlertLabel("router_peer_down", "watch_removed");
    assert.ok(removed);
    assert.equal(t(removed), zh ? "已停止检查" : "Watch removed");
  });

  const rows = (changes: Partial<RouterEntry>) => {
    const entries = (["web", "api", "share"] as const).map((id) => ({
      id, address: `${id}.example.com:8443`, checkedAt: time, lastSuccessAt: time, ...changes,
    }));
    return renderToStaticMarkup(<PublicEntries entries={entries} locale={locale} t={t} />);
  };

  test(`Router shows all three addresses, four states and local check times in ${locale}`, () => {
    assert.equal(renderToStaticMarkup(<PublicEntries locale={locale} t={t} />), "");
    const unchecked = rows({ checkedAt: null });
    assert.match(unchecked, zh ? /从外面访问.*主站.*API.*Share/ : /Public access.*Main site.*API.*Share/);
    assert.doesNotMatch(unchecked, /<time/);
    for (const [html, status] of [
      [unchecked, zh ? "还没检查" : "Not checked yet"],
      [rows({}), zh ? "正常" : "Healthy"],
      [rows({ reason: "http", httpStatus: 502 }), zh ? "打不开 · 代理返回 HTTP 502" : "Unreachable · Proxy returned HTTP 502"],
      [rows({ reason: "connect", lastSuccessAt: null }), zh ? "从没检查成功过。这台服务器可能访问不了自己的域名" : "No check has succeeded yet. This server may be unable to reach its own domain."],
    ]) {
      assert.equal(html.split(status).length - 1, 3);
      if (html !== unchecked) assert.equal(html.split(formatDateTime(time * 1000, locale)).length - 1, 3);
    }
    for (const reason of ["dns", "tls", "connect", "timeout", "http", "wrong_server", "router_busy"] as const) {
      const html = rows({ reason });
      assert.ok(html.includes(t(`metrics.entry.reason.${reason}`)));
      assert.doesNotMatch(html, /metrics\.entry|wrong_server|router_busy/);
    }
  });

  test(`off-site alerts distinguish a working, failing or unavailable email fallback in ${locale}`, () => {
    const channels = [{ channel: "telegram", enabled: false }, { channel: "bark", enabled: false }];
    const mail = { enabled: true, configured: true, down: true, count: 1, first: "o***@example.com", issues: [] };
    const render = (changes: Partial<OwnerAlertEmail>) => renderToStaticMarkup(
      <OffsiteAlertNotice channels={channels} email={{ ...mail, ...changes }} t={t} />,
    );
    assert.ok(render({ down: false }).includes(t("metrics.alerts.offsiteEmail")));
    const failing = render({});
    assert.ok(failing.includes(zh
      ? "Telegram 和 Bark 没开，平台邮件也发不出去。严重告警只能进站看到。"
      : "Telegram and Bark are off and platform email is failing. Urgent alerts are only visible on the site."));
    assert.ok(!failing.includes(t("metrics.alerts.offsiteEmail")));
    for (const change of [{ enabled: false }, { configured: false }, { count: 0, first: null }, { issues: [mail.first] }]) {
      assert.ok(render(change).includes(t("metrics.alerts.offsiteDisabled")));
    }
  });

  test(`off-site warning links to each channel only when both are off in ${locale}`, () => {
    const render = (telegram: boolean, bark: boolean) => renderToStaticMarkup(
      <OffsiteAlertNotice channels={[{ channel: "telegram", enabled: telegram }, { channel: "bark", enabled: bark }]} t={t} />,
    );
    assert.equal(renderToStaticMarkup(<OffsiteAlertNotice t={t} />), "");
    const html = render(false, false);
    assert.match(html, zh ? /站外告警没开。网站打不开时，你收不到提醒。/ : /Off-site alerts are off.*site goes down/);
    for (const channel of ["telegram", "bark"]) assert.ok(html.includes(`href="/settings/?section=${channel}"`));
    assert.equal(render(true, false), "");
    assert.equal(render(false, true), "");
    const off = [{ channel: "telegram", enabled: false }, { channel: "bark", enabled: false }];
    const mail = { enabled: true, configured: true, down: false, count: 1, first: "o***@example.com", issues: [] };
    const emailed = zh ? /没开，严重告警会晚约 10 分钟发到邮箱。/ : /Urgent alerts are emailed about 10 minutes later/;
    assert.match(renderToStaticMarkup(<OffsiteAlertNotice channels={off} email={mail} t={t} />), emailed);
    for (const change of [{ enabled: false }, { configured: false }, { count: 0, first: null }, { issues: ["o***@example.com"] }]) {
      assert.doesNotMatch(renderToStaticMarkup(<OffsiteAlertNotice channels={off} email={{ ...mail, ...change }} t={t} />), emailed);
    }
  });
}
