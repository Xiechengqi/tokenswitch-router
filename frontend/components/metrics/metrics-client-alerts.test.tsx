import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { retiredAlertLabel } from "@/lib/alerting";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { ClientMetricsItem } from "@/lib/types";
import { ClientStatusChip } from "./metrics-client-alerts";
import { MetricEventRow } from "./metric-event-row";

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (changes: Partial<ClientMetricsItem>) => renderToStaticMarkup(
    <ClientStatusChip item={{ installationId: "a", clientLabel: "alpha", status: "online", monitoringEnabled: true,
      platform: "linux", appVersion: "1", offlineEpisode: 0, ...changes }} now={1000} t={t} />,
  );

  test(`Client status keeps the chip at the start and gives notes room in ${locale}`, () => {
    for (const item of [{ clockOffsetMs: -2000 }, { entryFailingSince: 400 }]) {
      const html = render(item);
      assert.match(html, /\bjustify-items-start\b/);
      assert.match(html, /\bmin-w-28\b/);
    }
    assert.doesNotMatch(render({}), /min-w-28/);
  });

  test(`Client status shows actionable clock and entry failures in ${locale}`, () => {
    const slow = render({ clockOffsetMs: -11200, entryFailingSince: 280 });
    assert.ok(slow.includes(zh ? "时钟慢 11.2 秒" : "Clock 11.2 s slow"));
    assert.ok(slow.includes(zh ? "打不开，已 12 分钟" : "Unreachable for 12 min"));
    assert.match(slow, /text-xs text-amber-700/);
    assert.match(slow, /tabindex="0"/i);
    assert.doesNotMatch(slow, /<button|role="button"/);
    assert.ok(slow.includes(t("metrics.clients.clockHint")));
    assert.ok(render({ clockOffsetMs: 11200 }).includes(zh ? "时钟快 11.2 秒" : "Clock 11.2 s fast"));
    assert.match(render({ clockOffsetMs: -2000 }), /时钟慢|slow/);
    assert.match(render({ entryFailingSince: 400 }), /10 分钟|10 min/);
    for (const changes of [{}, { clockOffsetMs: 1999, entryFailingSince: 401 }, { clockOffsetMs: -1999 },
      { status: "offline", clockOffsetMs: 4000, entryFailingSince: 100 }, { monitoringEnabled: false, clockOffsetMs: 4000 }]) {
      assert.doesNotMatch(render(changes), /amber-700|时钟|Clock|打不开|Unreachable|tooltip-trigger/);
    }
  });

  test(`stopped Client alerts do not announce a recovery in ${locale}`, () => {
    const kind = "client_entry_failing";
    const reason = "watch_removed";
    const label = retiredAlertLabel(kind, reason);
    assert.ok(label);
    const html = renderToStaticMarkup(<MetricEventRow full={false} locale={locale} t={t}
      event={{ timestamp: 1000, severity: "warning", kind, message: "Client", details: { transition: "resolved", reason } }} />);
    assert.ok(html.includes(t(label)));
    assert.doesNotMatch(html, /已恢复|Resolved/);
  });
}
