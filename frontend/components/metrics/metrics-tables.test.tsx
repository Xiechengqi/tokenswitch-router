import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale } from "@/lib/i18n-all";
import type { MetricEvent } from "@/lib/types";
import { MetricEventRow } from "./metric-event-row";

const event: MetricEvent = {
  timestamp: 100, severity: "warning", kind: "host_cpu_pressure", message: "Legacy CPU message",
  copy: {
    titleZh: "主机 CPU 负载过高", titleEn: "Host CPU pressure",
    summaryZh: "已恢复正常。", summaryEn: "Back to normal.",
  },
  details: { transition: "resolved", incidentId: "incident-7" },
};

function render(locale: AppLocale, full: boolean, row = event) {
  return renderToStaticMarkup(
    <MetricEventRow event={row} full={full} locale={locale} t={(key) => messages[locale][key]} />,
  );
}

test("overview and event rows localize the transition and keep raw details collapsed", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    for (const full of [false, true]) {
      const html = render(locale, full);
      const visible = html.split("<details")[0];
      assert.match(visible, locale === "zh-CN" ? /主机 CPU 负载过高.*已恢复.*已恢复正常。/ : /Host CPU pressure.*Resolved.*Back to normal\./);
      assert.doesNotMatch(visible, /host_cpu_pressure|incident-7|Legacy CPU message/);
      if (full) {
        assert.match(html, /<details><summary[^>]*>(详情|Details)<\/summary>.*host_cpu_pressure.*incident-7.*<\/details>/s);
      } else {
        assert.doesNotMatch(html, /<details|<pre/);
      }
      assert.match(render(locale, full, { ...event, copy: undefined }), /Legacy CPU message/);
    }
  }
});

test("live rows use snapshot status and historical rows prefer their own transition", () => {
  const row = { ...event, copy: undefined, details: { status: "firing" } };
  assert.match(render("zh-CN", false, row), /触发中/);
  assert.match(render("en", true, { ...row, details: { status: "firing", transition: "escalated" } }), /Escalated/);
});
