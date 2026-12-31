import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages } from "@/lib/i18n-all";
import type { AccountUsageResponse, UsageModelRow } from "@/lib/types";
import {
  UsageModelTable, UsageSourceTable, UsageTotalsStrip, UsageTrendChart,
  bucketLabel, formatUsageValue, sortedModels,
} from "./account-usage-shared";

const t = (key: keyof typeof messages.en, values?: Record<string, string | number>) =>
  interpolate(messages.en[key], values);
const tokens = { inputTokens: 5, outputTokens: 1, cacheReadTokens: 4, cacheCreationTokens: 0, totalTokens: 10 };
const row = (model: string, usdMicros: string | null): UsageModelRow =>
  ({ model, usdMicros, ...tokens, requests: 1, unpriced: usdMicros == null });
const data: AccountUsageResponse = {
  ...tokens, period: "24h", days: 2, bucketGranularity: "hour", models: [], requests: 2, emptyRequests: 0,
  usdMicros: "100000", unpricedModels: [], inputUsdMicros: "80000", outputUsdMicros: "15000",
  cacheReadUsdMicros: "5000", cacheWriteUsdMicros: "0",
  daily: [{ ...tokens, date: "2026-01-02T09:00:00Z", requests: 2, usdMicros: "100000", inputUsdMicros: "100000" }],
};

test("hours use local clock time and days keep their UTC date", () => {
  const date = data.daily[0].date;
  assert.equal(bucketLabel(date, true), String(new Date(date).getHours()).padStart(2, "0") + ":00");
  assert.equal(bucketLabel("2026-01-02", false), "01-02");
  const html = renderToStaticMarkup(<UsageTrendChart usage={data} t={t} />);
  assert.match(html, /Hourly/);
  assert.match(html, /aria-pressed="true"[^>]*>Value/);
  assert.match(html, /:00/);
  assert.match(renderToStaticMarkup(<UsageTrendChart usage={{ ...data, bucketGranularity: "day", period: "7d" }} t={t} />), /Daily trend · UTC days/);
});

test("sort amounts without losing micros, put missing prices last, and retain unknown models with tokens", () => {
  const rows = [row("unknown", null), row("smaller", "9007199254740992"), row("larger", "9007199254740993"), { ...row("unknown", null), totalTokens: 0 }];
  assert.deepEqual(sortedModels(rows).map((r) => r.model), ["larger", "smaller", "unknown"]);
  const html = renderToStaticMarkup(<UsageModelTable models={rows} emptyRequests={3} t={t} />);
  assert.match(html, /Unknown model/);
  assert.match(html, /No price/);
  assert.match(html, /3 more requests failed and used no tokens/);
  assert.doesNotMatch(renderToStaticMarkup(<UsageModelTable models={[]} emptyRequests={0} t={t} />), /failed/);
  const headings = html.match(/<th [^>]*>/g) || [];
  assert.equal(headings.length, 8);
  assert.equal(headings.filter((h) => h.includes("hidden") && h.includes("table-cell")).length, 4);
  assert.match(html, /whitespace-nowrap/);
});

test("value formatting preserves small amounts, lower bounds and absent prices", () => {
  assert.equal(formatUsageValue("1"), "<$0.01");
  assert.equal(formatUsageValue("9999"), "<$0.01");
  assert.equal(formatUsageValue("1", true), "≥ $0.000001");
  assert.equal(formatUsageValue("10000"), "$0.01");
  assert.equal(formatUsageValue("1230000", true), "≥ $1.23");
  assert.equal(formatUsageValue(null), null);
  const partial = { ...data, unpriced: true, unpricedModels: ["missing"] };
  const html = renderToStaticMarkup(<UsageTotalsStrip totals={partial} t={t} />);
  assert.match(html, /At least \$0\.10\. missing/);
  assert.match(html, /href="\/account\/wallet\/"/);
  const tiny = renderToStaticMarkup(<UsageTotalsStrip totals={{ ...partial, usdMicros: "1" }} t={t} />);
  assert.match(tiny, /At least \$0\.000001/);
  const missing = { ...partial, usdMicros: null };
  assert.match(renderToStaticMarkup(<UsageTotalsStrip totals={missing} t={t} />), /Showing tokens only/);
  assert.doesNotMatch(renderToStaticMarkup(<UsageTrendChart usage={missing} t={t} />), /<button/);
});

test("sources show the Share address and distinguish payment from list price", () => {
  const usage = {
    ...data, byShare: [{ ...tokens, shareId: "s", subdomain: "small--node", shareName: "name", requests: 1, usdMicros: "40000" }],
    tokenMarket: { totalTokens: 20, requests: 1, usdMicros: "60000", paidUsdMicros: "20000" },
  };
  const html = renderToStaticMarkup(<UsageSourceTable usage={usage} t={t} />);
  assert.match(html, /By source/);
  assert.match(html, /small--node/);
  assert.match(html, /Token Market · paid \$0\.02/);
  assert.match(html, /\$0\.06/);
  assert.doesNotMatch(renderToStaticMarkup(<UsageSourceTable usage={data} t={t} />), /Token Market/);
});

test("sources rank the market by value alongside Shares, breaking ties by tokens", () => {
  const source = (shareId: string, totalTokens: number, usdMicros: string | null) =>
    ({ ...tokens, shareId, totalTokens, usdMicros });
  const usage = {
    ...data,
    byShare: [
      source("no-price", 500, null),
      source("zero-value", 400, "0"),
      source("fewer-tokens", 10, "60000"),
      source("highest-value", 5, "80000"),
    ],
    tokenMarket: { totalTokens: 20, usdMicros: "60000", paidUsdMicros: "20000" },
  };
  const html = renderToStaticMarkup(<UsageSourceTable usage={usage} t={t} />);
  assert.match(html, /highest-value.*Token Market.*fewer-tokens.*zero-value.*no-price/s);
});
