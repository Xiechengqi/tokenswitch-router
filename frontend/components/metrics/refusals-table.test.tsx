import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale } from "@/lib/i18n-all";
import type { LlmRefusalsResponse } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { RefusalsTable } from "./refusals-table";

const row = {
  model: "gpt-6.3-astra", unavailable: 55, busy: 10, limited: 4, admitted: 8,
  reason: "suspended", lastAtMs: 1_798_309_380_000,
};

function render(locale: AppLocale, items: LlmRefusalsResponse["items"]) {
  return renderToStaticMarkup(
    <RefusalsTable items={items} locale={locale} t={(key) => messages[locale][key]} />,
  );
}

for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";

  test(`running requests are a translated balance limit in ${locale}`, () => {
    const html = render(locale, [{ ...row, reason: "token_market_balance_busy" }]);
    assert.ok(html.includes(zh ? "运行中的请求可能用完余额" : "Running requests may use up the balance"));
  });

  test(`running requests can reserve the key limit in ${locale}`, () => {
    const html = render(locale, [{ ...row, reason: "token_market_key_busy" }]);
    assert.ok(html.includes(zh ? "进行中的请求占用了 Key 额度" : "Running requests are using the key’s spending limit"));
  });

  test(`refusals show separate counts, a translated reason and the routes link in ${locale}`, () => {
    const html = render(locale, [row]);
    assert.match(html, /gpt-6\.3-astra.*>55<.*>10<.*>4<.*>8</);
    assert.match(html, zh ? /没有卖家.*卖家全忙.*买家自己的限制.*接成的单数.*已暂停接单/ : /No seller.*All sellers busy.*Buyer limits.*Orders accepted.*Orders suspended/);
    assert.ok(html.includes(formatDateTime(row.lastAtMs, locale)));
    assert.match(html, zh ? /这些请求没有建单，不计入上面的失败率。/ : /excluded from the failure rate above/);
    assert.ok(html.includes('href="/token-market/?view=manage&amp;tab=routes"'));
    assert.match(html, /overflow-x-auto/);
    assert.doesNotMatch(html, />suspended</);
  });

  test(`search refusals only count as buyer limits in ${locale}`, () => {
    const html = render(locale, [{
      ...row, model: "gpt-6.1-sol", unavailable: 0, busy: 0, limited: 3, admitted: 0,
      reason: "token_market_search_unavailable",
    }]);
    assert.match(html, /gpt-6\.1-sol.*>0<.*>0<.*>3<.*>0</);
    assert.ok(html.includes(zh ? "不能联网搜索" : "Web search is unavailable"));
    assert.doesNotMatch(html, /token_market_search_unavailable/);
  });

  test(`supplier scope is a translated buyer limit in ${locale}`, () => {
    const html = render(locale, [{
      ...row, unavailable: 0, busy: 0, limited: 4, admitted: 0, reason: "token_market_supplier_scope",
    }]);
    assert.match(html, /gpt-6\.3-astra.*>0<.*>0<.*>4<.*>0</);
    assert.ok(html.includes(zh ? "Key 限定的供应商没有卖家" : "Key&#x27;s suppliers have no seller"));
    assert.doesNotMatch(html, /token_market_supplier_scope/);
  });

  test(`sellers the buyer stopped using are a translated buyer limit in ${locale}`, () => {
    const html = render(locale, [{
      ...row, unavailable: 0, busy: 0, limited: 4, admitted: 0, reason: "token_market_excluded_sellers",
    }]);
    assert.ok(html.includes(zh ? "只剩买家不再用的卖家" : "Only sellers the buyer stopped using"));
    assert.doesNotMatch(html, /token_market_excluded_sellers/);
  });

  test(`empty refusals show the range-specific message in ${locale}`, () => {
    const html = render(locale, []);
    assert.match(html, zh ? /这段时间没有被拒的请求。/ : /No requests were refused during this period\./);
    assert.doesNotMatch(html, /gpt-6\.3-astra/);
  });

  test(`refusals explain delivery and upstream failures in ${locale}`, () => {
    const codes = [
      "incomplete_response", "invalid_stream", "invalid_response_body", "stream_error", "deadline",
      "rejected", "upstream_error", "upstream_timeout", "outcome_unknown", "missing_usage", "conflicting_receipt",
    ];
    const html = render(locale, codes.map((reason, i) => ({ ...row, model: `model-${i}`, reason })));
    assert.ok(html.includes(zh ? "响应未完整送达" : "Incomplete delivery"));
    assert.doesNotMatch(html, />其他<|>Other</);
    for (const code of codes) assert.ok(!html.includes(code));
  });

  test(`refusal reasons never expose unknown codes in ${locale}`, () => {
    const html = render(locale, ["account_busy", "not_listed", "new_unknown_reason"].map(
      (reason, i) => ({ ...row, model: `model-${i}`, reason }),
    ));
    assert.match(html, zh ? /账号池并发已满.*暂无挂售.*其他/ : /Account at capacity.*No listings.*Other/);
    assert.doesNotMatch(html, /new_unknown_reason|account_busy|not_listed/);
  });
}
