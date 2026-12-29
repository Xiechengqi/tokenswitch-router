import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { MetricsSnapshot } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { DatabaseHealth } from "./entry-health";

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (database?: MetricsSnapshot["database"]) =>
    renderToStaticMarkup(<DatabaseHealth database={database} locale={locale} t={t} />);
  const zh = locale === "zh-CN";

  test(`main database waits and missing data in ${locale}`, () => {
    assert.equal(render(), "");
    const row = render({ lastWaitMs: 2, hourMaxMs: 1300 });
    assert.ok(row.includes(zh ? "主数据库" : "Main database"));
    assert.ok(row.includes(zh
      ? "响应正常，最近等待 2 毫秒，最近一小时最慢 1.3 秒。"
      : "Responding normally. Last wait 2 ms, longest in the past hour 1.3 s."));
    assert.ok(render({ lastWaitMs: 0, hourMaxMs: 2 }).includes(zh ? "不到 1 毫秒" : "under 1 ms"));
  });

  test(`unresponsive database shows the local start time in ${locale}`, () => {
    const since = 1_767_225_600;
    const time = formatDateTime(since * 1000, locale);
    const row = render({ since });
    assert.ok(row.includes(zh ? `没有响应，从 ${time} 开始。` : `No response since ${time}.`));
    assert.doesNotMatch(row, /响应正常|Responding normally|metrics\.database|undefined|NaN/);
  });
}
