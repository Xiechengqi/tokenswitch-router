import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages, type AppLocale } from "@/lib/i18n-all";
import type { LlmUnservedResponse } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { UnservedTable } from "./unserved-table";

const row = {
  share: "studio", model: "model-1", reason: "upstream_limit", requests: 22,
  countsAsFailure: true, lastAt: 1_798_309_380,
};

function render(locale: AppLocale, items: LlmUnservedResponse["items"], totalGroups = items.length) {
  const data = { range: "7d", totalGroups, totalRequests: 300, items };
  return renderToStaticMarkup(
    <UnservedTable data={data} locale={locale} t={(key, values) => interpolate(messages[locale][key], values)} />,
  );
}

const labels = [
  ["upstream_limit", "上游限流", "Upstream rate limit"],
  ["upstream_auth", "上游账号鉴权失败", "Upstream account authentication failed"],
  ["upstream_error", "上游返回错误", "Upstream error"],
  ["service_error", "服务出错", "Service error"],
  ["capacity", "服务容量不足", "Service at capacity"],
  ["timeout", "超时", "Timed out"],
  ["transport_error", "连接中断", "Connection lost"],
  ["protocol_error", "响应格式有误", "Invalid response format"],
  ["feature_disabled", "Share 没开放这个功能", "Feature disabled on this Share"],
  ["client_moved", "Client 的账号已搬走或正在搬", "Client accounts moved or moving"],
  ["price_missing", "没有设置价格", "No price set"],
  ["quota_used", "额度用完", "Quota used up"],
  ["policy_rejected", "并发已满或其他限制", "Concurrency limit or other restriction"],
  ["client_error", "请求有误", "Invalid request"],
  ["cancelled", "请求方取消", "Caller cancelled"],
  ["unknown", "原因未知", "Unknown reason"],
] as const;

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";

  test(`every unserved reason is translated in ${locale}`, () => {
    for (const [reason, chinese, english] of labels) {
      const html = render(locale, [{ ...row, reason }]);
      assert.ok(html.includes(`>${zh ? chinese : english}<`), reason);
      assert.ok(!html.includes(`>${reason}<`));
    }
  });

  test(`unserved rows show the failure flag, last time and safe fallbacks in ${locale}`, () => {
    const html = render(locale, [
      row,
      { ...row, model: "-", reason: "unrecognized_code", countsAsFailure: false },
      { ...row, model: "", reason: "SHARE_CAPABILITY_DISABLED", countsAsFailure: false },
    ]);
    assert.match(html, zh ? /studio.*model-1.*上游限流.*>22<.*>是<.*>—<.*原因未知.*>否</
      : /studio.*model-1.*Upstream rate limit.*>22<.*>Yes<.*>—<.*Unknown reason.*>No</);
    assert.ok(html.includes(formatDateTime(row.lastAt * 1000, locale)));
    assert.ok(html.includes(zh ? "标为「否」的不计入服务失败率。" : "excluded from the service failure rate"));
    assert.equal(html.match(/>—</g)?.length, 2);
    assert.doesNotMatch(html, /unrecognized_code|SHARE_CAPABILITY_DISABLED/);
    assert.match(html, /overflow-x-auto/);
  });

  test(`the top 20 groups and empty state are distinct in ${locale}`, () => {
    const items = Array.from({ length: 20 }, (_, i) => ({ ...row, model: `m-${i}` }));
    const note = zh ? "共 35 组，只显示次数最多的 20 组。" : "Showing the 20 most frequent groups out of 35.";
    const html = render(locale, items, 35);
    assert.ok(html.includes(note));
    assert.equal(html.match(/>m-\d+</g)?.length, 20);
    assert.doesNotMatch(render(locale, items), /只显示|most frequent groups/);
    assert.match(render(locale, []), zh ? /这段时间没有未成功的请求。/ : /No unsuccessful requests during this period\./);
  });

  test(`the clear dialog names the Token Market routing records in ${locale}`, () => {
    const text = messages[locale]["metrics.clearDesc"];
    assert.match(text, zh ? /LLM 指标和 Token 市场的路由记录。事故历史、业务日志和配置均保留。/
      : /LLM metrics and Token Market routing records.*Incident history, business logs and settings stay intact\./);
  });
}
