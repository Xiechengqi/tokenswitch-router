import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { AlertIncident } from "@/lib/types";
import { AlertStatus, IncidentSummary, NeedsAttention } from "./incident-summary";

const incident: AlertIncident = {
  id: "a1", kind: "market_token_dispute", status: "firing", severity: "critical", closeMode: "auto",
  entityKind: "token_order", entityId: "tm_23", fingerprint: "internal", scope: "client",
  title: "Review", message: "Review (token_order tm_23)", details: { orderId: "tm_23", url: "//evil.test" },
  startedAt: 1, lastSeenAt: 2, lastTransitionAt: 2, occurrenceCount: 1,
  copy: {
    titleZh: "买家申诉", titleEn: "Buyer dispute",
    summaryZh: "订单 tm_23 需要复核。请查看凭证。", summaryEn: "Review order tm_23. Check the receipt.",
    actionZh: "请在风控中处理。", actionEn: "Review it under Risk.",
  },
  link: { href: "/token-market/?view=manage&tab=risk#tm-claims", labelKey: "metrics.alerts.openRisk" },
};

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (changes: Partial<AlertIncident> = {}) => renderToStaticMarkup(
    <IncidentSummary incident={{ ...incident, ...changes }} locale={locale} t={t} />,
  );

  test(`incident advice and links are localized and only local paths are accepted in ${locale}`, () => {
    const html = render();
    assert.match(html, zh ? /请在风控中处理。.*打开风控/ : /Review it under Risk\..*Open risk management/);
    assert.match(html, /href="\/token-market\/\?view=manage&amp;tab=risk#tm-claims"/);
    assert.equal(html.split("tm_23").length, 2);
    assert.doesNotMatch(html, /evil\.test|token_order/);
    const buyer = 'https://evil.test/<a href="//evil.test">link</a>';
    assert.doesNotMatch(render({ link: undefined, copy: { ...incident.copy!, summaryZh: buyer, summaryEn: buyer } }), /<a /);
    assert.doesNotMatch(render({ status: "resolved", resolvedAt: 3 }), /<a |请在风控|Review it under Risk/);
    for (const href of ["https://evil.test", "//evil.test", "/\\evil.test", "/\t/evil.test", "javascript:alert(1)"]) {
      assert.doesNotMatch(render({ link: { ...incident.link!, href } }), /href=/);
    }
    const copy = { ...incident.copy!, actionZh: undefined, actionEn: undefined };
    assert.doesNotMatch(render({ copy }), /<strong|建议|Suggested action/);
  });

  test(`only useful missing references are shown in ${locale}`, () => {
    const copy = { ...incident.copy!, summaryZh: "", summaryEn: "" };
    assert.match(render({ copy }), zh ? /编号 tm_23/ : /ID tm_23/);
    for (const [entityKind, entityId] of [["router", "router"], ["usage_comparison", "internal-123"], ["finance_control", "1"]]) {
      const html = render({ copy, entityKind, entityId, message: `Review (${entityKind} ${entityId})`, details: {} });
      assert.doesNotMatch(html, /router|internal-123|usage_comparison|finance_control|编号 |ID /);
    }
    assert.doesNotMatch(render({ details: { subscriptionId: "tm_23" } }), /编号 |ID /);
  });

  test(`needs attention shows only the first three firing incidents in backend order in ${locale}`, () => {
    const overview = (n: number, total = n) => renderToStaticMarkup(
      <NeedsAttention locale={locale} t={t} snapshot={{
        firingCount: total,
        incidents: [
          { ...incident, status: "acknowledged", id: "held" },
          ...Array.from({ length: n }, (_, i) => ({ ...incident, id: "item-" + i })),
          { ...incident, status: "silenced", id: "quiet" },
        ],
      }} />,
    );
    assert.equal(overview(0), "");
    for (const n of [3, 5]) {
      const html = overview(n);
      assert.match(html, zh ? /需要处理.*买家申诉.*订单 tm_23/ : /Needs attention.*Buyer dispute.*Review order tm_23/);
      assert.deepEqual([...html.matchAll(/incident=([^"]+)/g)].map(m => m[1]), ["item-0", "item-1", "item-2"]);
      assert.doesNotMatch(html, /查看凭证|Check the receipt|token_order|<button/);
      assert.equal(html.includes(zh ? "还有 2 条" : "2 more"), n === 5);
    }
    assert.match(overview(3, 503), zh ? /还有 500 条/ : /500 more/);
  });

  test(`the status links to alerts and the separate count works even when healthy in ${locale}`, () => {
    for (const status of ["healthy", "warning", "critical", "unavailable"] as const) {
      for (const count of [0, 1, 2]) {
        const html = renderToStaticMarkup(
          <AlertStatus t={t} status={status} snapshot={{ handledCount: count, firstHandledId: "first+held" }}>
            <span>{status}</span>
          </AlertStatus>,
        );
        assert.equal(html.includes('href="/metrics/?tab=alerts"'), status !== "healthy");
        assert.equal(html.includes("incident=first%2Bheld"), count > 0);
        if (count) assert.ok(html.includes(zh ? `另有 ${count} 条已确认或静默` : `${count} more acknowledged or silenced`));
        else assert.doesNotMatch(html, /另有|acknowledged/);
      }
    }
  });
}
