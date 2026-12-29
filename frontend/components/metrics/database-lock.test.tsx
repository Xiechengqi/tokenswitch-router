import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { MetricsSnapshot } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { DatabaseLockDetails } from "./entry-health";
import { formatChartTime } from "./metrics-utils";

type Lock = NonNullable<MetricsSnapshot["databaseLock"]>;
const data: Lock = {
  since: 1_767_225_600, windowSecs: 3600, busyRatio: 0.4, heldMs: 1_440_000, waitedMs: 200_000,
  top: [
    { location: "src/share_daily/routes.rs:614", count: 1234, heldMs: 1_440_000, maxMs: 1500, maxAt: 1_767_226_000, waitedMs: 200_000 },
  ],
};

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const render = (databaseLock?: Lock) =>
    renderToStaticMarkup(<DatabaseLockDetails databaseLock={databaseLock} locale={locale} t={t} />);

  test(`database lock summary and scrollable table in ${locale}`, () => {
    assert.equal(render(), "");
    assert.equal(render({ ...data, top: [] }), "");
    const html = render(data);
    assert.doesNotMatch(html, /<details[^>]*\bopen\b|metrics\.database|undefined|NaN/);
    assert.match(html, /<summary[^>]*outline-offset-\[-2px\]/);
    assert.equal(html.match(/<summary[^>]*>(.*?)<\/summary>/s)?.[1], zh
      ? "谁占用了主数据库：最近一小时占用 40% 的时间，其他请求共等了 3 分 20 秒"
      : "Who used the main database? It was busy 40% of the past hour. Other requests waited 3 min 20 s in total.");
    assert.ok(html.includes(zh
      ? "等待是所有排队请求的时间相加，可能比一小时还长。"
      : "Wait time adds up across all queued requests and can exceed an hour."));
    assert.match(html, /overflow-x-auto[^>]*><table/);
    const cells = (tag: string) => Array.from(html.matchAll(new RegExp(`<${tag} [^>]*>(.*?)</${tag}>`, "g")), (m) => m[1]);
    assert.deepEqual(cells("th"), zh
      ? ["代码位置", "次数", "合计占用", "单次最长", "最长发生在", "让别人等了"]
      : ["Code location", "Count", "Total held", "Longest hold", "Longest hold started", "Wait for others"]);
    assert.deepEqual(cells("td"), [
      data.top[0].location, "1,234", zh ? "24 分 0 秒" : "24 min 0 s", zh ? "1.5 秒" : "1.5 s",
      formatDateTime(data.top[0].maxAt * 1000, locale), zh ? "3 分 20 秒" : "3 min 20 s",
    ]);
  });

  test(`database lock uses the local start time before a full hour in ${locale}`, () => {
    const html = render({ ...data, windowSecs: 3599 });
    const time = formatChartTime(data.since, locale);
    assert.ok(html.includes(zh ? `从 ${time} 起占用 40% 的时间` : `busy 40% of the time since ${time}`));
    assert.doesNotMatch(html, /最近一小时|past hour/);
  });
}
