import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages } from "@/lib/i18n-all";
import { PROVIDER_INCOME_HREF } from "@/lib/dashboard-nav";
import { ProviderUsagePeople, ProviderPersonDetail } from "./provider-usage-people";
import type { ProviderUsageResponse, ProviderUsagePerson, AccountUsageResponse, UsageConversation, UsageConversationList, UsageModelRow, UsageRequest } from "@/lib/types";
import { ConversationList, conversationTitle, rankUsage, remainingUsage } from "./account-usage-conversations";
import { ConversationDetail, costFact, requestReasons } from "./account-usage-detail";
import { usageLocation, usageDetailHref } from "./account-usage-navigation";
import {
  UsageModelTable, UsageSourceTable, UsageTokenMixBar, UsageTotalsStrip, UsageTrendChart, UsageWaitBar,
  bucketLabel, formatUsageValue, providerAmount, sortedModels,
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

const wait = { totalMs: 80000, firstMs: 40000, outputMs: 30000, unknownMs: 10000, slowOutput: 1, slowFirst: 1, slowUnknown: 0 };
const conversation = (i: number): UsageConversation => ({
  ...tokens, id: "s:" + i, firstMs: 1, lastMs: i, tool: null, failed: 0, models: ["example"], modelCount: 1,
  shares: [{ shareId: "s", subdomain: "share--test" }], shareCount: 1, averageContext: 9, maxContext: 9, requests: 1,
  wait: { ...wait, totalMs: 500 - i }, usdMicros: String(100000 + i),
});

test("consumer bars hide unknown cache estimates and break out unrecorded first tokens", () => {
  const cacheMiss = { count: 2, extraUsdMicros: "1230000", unpriced: false };
  for (const miss of [undefined, { ...cacheMiss, count: 0 }]) {
    assert.doesNotMatch(renderToStaticMarkup(<UsageTokenMixBar totals={{ ...data, cacheMiss: miss }} t={t} />), /cache miss/i);
  }
  const html = renderToStaticMarkup(<UsageTokenMixBar totals={{ ...data, cacheMiss }} t={t} />);
  assert.match(html, /2 cache misses.*\$1.23/i);
  assert.equal(renderToStaticMarkup(<UsageWaitBar wait={{ ...wait, totalMs: 0 }} t={t} locale="en" />), "");
  const bar = renderToStaticMarkup(<UsageWaitBar wait={wait} market t={t} locale="en" />);
  assert.match(bar, /50%/);
  assert.match(bar, /Not recorded/);
  assert.match(bar, /Token Market/);
});

test("conversation tabs keep exact money order, ties use recency and the unlisted amount reconciles", () => {
  const a = { ...conversation(1), usdMicros: "9007199254740993" };
  const b = { ...conversation(2), usdMicros: "9007199254740992" };
  const items = [a, b, { ...conversation(3), usdMicros: null }];
  assert.equal(rankUsage(items, "cost")[0], a);
  assert.equal(rankUsage(items, "recent")[0], items[2]);
  assert.equal(rankUsage(items, "slow")[0], a);
  assert.equal(rankUsage([a, { ...a, lastMs: 7 }], "cost")[0].lastMs, 7);
  assert.equal(rankUsage(Array.from({ length: 130 }, (_, i) => conversation(i)), "recent").length, 100);
  const rest = remainingUsage(items, [a], { count: 4, usdMicros: "3", unpriced: false });
  assert.equal(rest.usdMicros, "9007199254740995");
  assert.equal(rest.count, 6);
  assert.ok(rest.unpriced);
});

test("list starts with ten rows, a market link and the unassigned group has its own title", () => {
  const rows: UsageConversationList = {
    items: Array.from({ length: 40 }, (_, i) => conversation(i)), total: 42,
    rest: { count: 2, totalTokens: 20, requests: 2, usdMicros: "80000" },
  };
  const html = renderToStaticMarkup(<ConversationList list={rows} t={t} locale="en" select={() => {}}
    usage={{ ...data, tokenMarket: { totalTokens: 3, usdMicros: "3000", paidUsdMicros: "2000" } }} />);
  assert.equal((html.match(/id="usage-conversation-/g) ?? []).length, 10);
  assert.match(html, /Show more/);
  assert.match(html, /href="\/token-market\/\?view=usage"/);
  assert.equal(conversationTitle({ ...conversation(1), tool: "Codex", id: "none" }, t), "Unassigned requests");
  assert.equal(conversationTitle({ ...conversation(1), tool: "Codex" }, t), "Codex");
  assert.match(conversationTitle({ ...conversation(1), modelCount: 3 }, t), /example.*2 more/);
});

const request: UsageRequest = {
  ...tokens, atMs: 2, model: "example", source: { shareId: "s" }, statusCode: 200,
  latencyMs: 30000, firstTokenMs: 15000, usdMicros: "290000",
};

test("untimed requests remain in recent details but never rank as slow", () => {
  const restart = { ...request, latencyMs: 0, statusCode: 0, atMs: 3 };
  assert.deepEqual(rankUsage([restart, request], "slow"), [request]);
  assert.equal(rankUsage([restart, request], "recent")[0], restart);
  const unmeasured = { ...conversation(1), wait: { ...conversation(1).wait, totalMs: 0 } };
  assert.deepEqual(rankUsage([unmeasured], "slow"), []);
  const html = renderToStaticMarkup(<ConversationDetail
    detail={{ summary: unmeasured, items: [restart], total: 1 }} period="24h" locale="en" t={t} />);
  assert.match(html, />—</);
});

test("details show facts only when the source data supports them", () => {
  const row = { ...conversation(1), cacheReadUsdMicros: "20000", outputUsdMicros: "10000" };
  assert.match(costFact(row, t, "en"), /context/);
  assert.match(costFact({ ...row, outputUsdMicros: "30000" }, t, "en"), /output/);
  assert.equal(costFact({ ...row, cacheWriteUsdMicros: "30000" }, t, "en"), "Most of the cost was input not read from cache.");
  assert.equal(costFact({ ...row, id: "none" }, t, "en"), "");
  assert.equal(costFact({ ...row, unpriced: true }, t, "en"), "");
  assert.equal(costFact(conversation(1), t, "en"), "");
  assert.match(requestReasons(request, t, "en").join(" "), /first token/i);
  assert.match(requestReasons({ ...request, firstTokenMs: 1000, outputTokens: 6200 }, t, "en").join(" "), /6,200.*29/);
  assert.deepEqual(requestReasons({ ...request, latencyMs: 29999 }, t, "en"), []);
  assert.deepEqual(requestReasons({ ...request, firstTokenMs: null }, t, "en"), []);
  const cacheMiss = { extraUsdMicros: "820000", gapSeconds: 2520, changedShare: true };
  const message = requestReasons({ ...request, statusCode: 502, cacheMiss }, t, "en").join(" ");
  assert.match(message, /502/);
  assert.match(message, /\$0.82.*42.*source/i);
  assert.doesNotMatch(requestReasons({ ...request, cacheMiss: { ...cacheMiss, extraUsdMicros: null } }, t, "en").join(" "), /\$/);
});

test("detail shows the selected period, copyable id, top limit and only supported recovery hints", () => {
  const render = (id: string, tool: string) => renderToStaticMarkup(<ConversationDetail
    detail={{ summary: { ...conversation(1), id, tool }, items: [request], total: 1459 }} period="24h" locale="en" t={t} />);
  for (const tool of ["Codex", "Claude Code"]) {
    const html = render("s:abc", tool);
    assert.match(html, /24h/);
    assert.match(html, /abc/);
    assert.match(html, /Codex and Claude Code/);
    assert.match(html, /100.*1,459/);
  }
  assert.doesNotMatch(render("s:abc", "pi"), /Codex and Claude Code/);
  assert.doesNotMatch(render("none", "Codex"), /Conversation ID|Codex and Claude Code/);
  assert.doesNotMatch(render("s:~opaque", "Codex"), /opaque|Codex and Claude Code/);
});

test("usage deep links retain period, hash and query escaping, and stay out of the provider view", () => {
  const href = usageDetailHref("https://example.org/account/usage/?x=1#anchor", "s:~a+b/c=", "30d");
  const url = new URL(href, "https://example.org");
  assert.equal(url.hash, "#anchor");
  assert.equal(url.searchParams.get("x"), "1");
  assert.deepEqual(usageLocation(url.searchParams), { id: "s:~a+b/c=", period: "30d" });
  assert.deepEqual(usageLocation(new URLSearchParams("view=provider&conversation=s:one&period=bad")), { id: "", period: "7d" });
});

test("both languages explain the estimate and leave unknown costs blank", () => {
  const zh: typeof t = (key, values) => interpolate(messages["zh-CN"][key], values);
  const sample = { ...conversation(1), averageContext: 150000, cacheReadUsdMicros: "20000" };
  assert.equal(costFact({ ...sample, inputUsdMicros: "30000" }, zh, "zh-CN"), "大头是没走缓存的输入");
  for (const [locale, text] of [["zh-CN", zh], ["en", t]] as const) {
    const fact = costFact(sample, text, locale);
    assert.match(fact, locale === "en" ? /context/ : /上文/);
    const bar = renderToStaticMarkup(<UsageWaitBar wait={wait} t={text} locale={locale} />);
    assert.match(bar, locale === "en" ? /30 s or longer · 2 total/ : /30 秒以上的有 2 次/);
    const unknownOnly = { ...wait, slowOutput: 0, slowFirst: 0, slowUnknown: 8 };
    assert.match(renderToStaticMarkup(<UsageWaitBar wait={unknownOnly} t={text} locale={locale} />), locale === "en"
      ? />30 s or longer · 8 total, 8 with no first token time</
      : />30 秒以上的有 8 次，8 次没记录首字时间</);
    const allSlowParts = { ...wait, slowOutput: 2, slowFirst: 1, slowUnknown: 5 };
    assert.match(renderToStaticMarkup(<UsageWaitBar wait={allSlowParts} t={text} locale={locale} />), locale === "en"
      ? />30 s or longer · 8 total, 2 mostly output, 1 mostly waiting for the first token, 5 with no first token time</
      : />30 秒以上的有 8 次，2 次输出长，1 次等第一个字久，5 次没记录首字时间</);
    const html = renderToStaticMarkup(<UsageTokenMixBar totals={{ ...sample,
      cacheMiss: { count: 1, extraUsdMicros: null, unpriced: true } }} t={text} />);
    assert.match(html, locale === "en" ? /previous context/ : /上次已有的上文/);
    assert.doesNotMatch(html, /约多花|extra cost|\{\w+\}/);
    assert.ok(text("account.usage.missing"));
    assert.ok(text("account.usage.back"));
  }
  assert.equal(conversationTitle({ ...sample, id: "none" }, zh), "未归入对话");
  assert.equal(zh("account.usage.missing"), "这段时间没有这次对话");
});

const person = (i: number): ProviderUsagePerson => ({
  ...tokens, email: `person${i}@example.org`, lastMs: i + 1, requests: 1, usdMicros: "1000000",
  failedRequests: 0, cancelledRequests: 0, failureReasons: {},
  shares: [{ shareId: "a/b&c", subdomain: "small--node", requests: 1, totalTokens: 10, usdMicros: "1000000", failedRequests: 0 }],
  sharesRest: 0, models: [row("example", "1000000")], modelsRest: 0,
  daily: [{ date: "2026-02-01", totalTokens: 10, usdMicros: "1000000" }],
});
const emptyGroup = {
  count: 0, requests: 0, inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheCreationTokens: 0,
  totalTokens: 0, failedRequests: 0, cancelledRequests: 0, usdMicros: null,
};
const provider: ProviderUsageResponse = {
  ...tokens, period: "7d", days: 7, installations: [], usdMicros: "1000000", requests: 1, peopleTotal: 1,
  split: { owner: { ...emptyGroup, ...tokens, count: 1, requests: 1, usdMicros: "1000000" },
    others: emptyGroup, tokenMarket: emptyGroup, unnamed: emptyGroup },
  people: [{ ...person(0), kind: "owner" }], peopleRest: emptyGroup, failedRequests: 0, cancelledRequests: 0,
};

test("provider percentages distinguish positive shares below one percent from zero before rounding", () => {
  const amount = (usdMicros: string) => providerAmount({ ...tokens, usdMicros }, provider, t);
  assert.equal(amount("0"), "$0.00 (0%)");
  assert.equal(amount("1"), "<$0.01 (<1%)");
  assert.equal(amount("9999"), "<$0.01 (<1%)");
  assert.equal(amount("10000"), "$0.01 (1%)");
});

test("provider totals link to income and only show nonempty groups with supported percentages", () => {
  const html = renderToStaticMarkup(<UsageTotalsStrip totals={provider} t={t} />);
  assert.ok(html.includes(PROVIDER_INCOME_HREF));
  assert.doesNotMatch(html, /account\/wallet|Token Market/);
  assert.match(html, /<\/p><div class="[^"]*mt-0\.5[^"]*"><span[^>]*>You</);
  assert.match(html, /100%/);
  const split = { ...provider.split!, owner: { ...provider.split!.owner, unpriced: true },
    others: { ...emptyGroup, ...tokens, count: 2, unpriced: true } };
  const partial = renderToStaticMarkup(<UsageTotalsStrip totals={{ ...provider, split, unpriced: true }} t={t} />);
  assert.match(partial, /≥ \$1\.00/);
  assert.match(partial, /No price/);
  assert.match(partial, /flex-wrap gap-x-3/);
  assert.doesNotMatch(partial, /100%|·/);
  const unpriced = renderToStaticMarkup(<UsageTotalsStrip totals={{ ...provider, usdMicros: null, unpriced: true,
    split: { ...split, owner: emptyGroup } }} t={t} />);
  assert.ok(unpriced.includes(PROVIDER_INCOME_HREF));
  assert.match(unpriced, /No price/);
  assert.doesNotMatch(renderToStaticMarkup(<UsageTotalsStrip totals={data} t={t} />), /tab=income/);
});

test("provider people rank by exact micros, failures and recency and start with ten closed rows", () => {
  const people = Array.from({ length: 35 }, (_, i) => person(i));
  people[0].usdMicros = "9007199254740993";
  people[1].usdMicros = "9007199254740992";
  people[3] = { ...people[3], failedRequests: 21, failureReasons: { busy: 21 } };
  assert.equal(rankUsage(people, "cost")[0], people[0]);
  assert.equal(rankUsage(people, "failed")[0], people[3]);
  assert.equal(rankUsage(people, "recent")[0], people[34]);
  const usage = { ...provider, people, peopleTotal: 37, peopleRest: { ...emptyGroup, count: 2, usdMicros: "3000000" } };
  const html = renderToStaticMarkup(<ProviderUsagePeople usage={usage} t={t} locale="en" />);
  assert.equal((html.match(/aria-expanded="false"/g) ?? []).length, 10);
  assert.match(html, /Show more/);
  assert.match(html, /27 more.*\$28\.00/);
  assert.doesNotMatch(html, /limits=/);
  const blank = { ...provider, totalTokens: 0, people: [], peopleTotal: 0 };
  assert.equal(renderToStaticMarkup(<ProviderUsagePeople usage={blank} t={t} locale="en" />), "");
});

test("expanded people use focusable single bars, Share limits and model rows, with no unnamed or market edit link", () => {
  const detail = (p: ProviderUsagePerson) => renderToStaticMarkup(<ProviderPersonDetail person={p} hourly={false} t={t} />);
  const html = detail({ ...person(1), sharesRest: 2, modelsRest: 1 });
  assert.match(html, /href="\/\?limits=a%2Fb%26c"/);
  assert.doesNotMatch(html, /0 failed/);
  assert.match(html, /role="img"[^>]*aria-label="[^"]*02-01[^"]*\$1\.00"[^>]*tabindex="0"/i);
  assert.match(html, /example/);
  for (const kind of ["unnamed", "tokenMarket"] as const) {
    const fallback = detail({ ...person(1), kind, usdMicros: null, unpriced: true });
    assert.doesNotMatch(fallback, /limits=/);
    assert.match(fallback, /aria-label="[^"]*02-01[^"]*10 [Tt]okens?"/);
  }
});

test("both languages explain provider value, failed-only people and separate cancellations", () => {
  const failed = { ...person(1), ...emptyGroup, failedRequests: 3, cancelledRequests: 4,
    failureReasons: { busy: 2, quota: 1 }, models: [], shares: [{ ...person(1).shares[0], ...emptyGroup, failedRequests: 3 }] };
  const usage = { ...provider, ...emptyGroup, people: [failed], failedRequests: 3, cancelledRequests: 4 };
  for (const locale of ["zh-CN", "en"] as const) {
    const translate: typeof t = (key, values) => interpolate(messages[locale][key], values);
    const zh = locale === "zh-CN";
    const totals = renderToStaticMarkup(<UsageTotalsStrip totals={provider} t={translate} />);
    assert.match(totals, zh ? /不是收入。收入看.*供应商中心/ : /not income.*Provider center/i);
    const list = (page: ProviderUsageResponse) => renderToStaticMarkup(<ProviderUsagePeople usage={page} t={translate} locale={locale} />);
    assert.match(list(provider), zh ? /person0@example.org（自己）/ : /person0@example.org \(you\)/);
    assert.match(list({ ...provider, usdMicros: "101000000" }), zh ? /\$1\.00（&lt;1%）/ : /\$1\.00 \(&lt;1%\)/);
    const shares = [person(1).shares[0], { ...person(2).shares[0], shareId: "second", subdomain: "other" }];
    const summary = (sharesRest: number) => list({ ...provider, people: [{ ...person(1), shares, sharesRest }] });
    assert.match(summary(0), zh ? /small--node 等 2 个 Share/ : /small--node and 1 more Share\b/);
    assert.match(summary(3), zh ? /small--node 等 5 个 Share/ : /small--node and 4 more Shares/);
    const html = list(usage);
    assert.match(html, zh ? /没有用量/ : /No usage/);
    assert.match(html, /flex-wrap gap-x-3/);
    assert.match(html, zh ? /3 次没成功，最多的是并发满了或暂时排不上（2）/ : /3 failed, top reason “Busy or at capacity” \(2\)/);
    assert.doesNotMatch(html, /取消|cancel|·/i);
    const failures = (failedRequests: number, failureReasons: ProviderUsagePerson["failureReasons"]) =>
      list({ ...usage, failedRequests, people: [{ ...failed, failedRequests, failureReasons }] });
    assert.match(failures(31, { upstream: 31, quota: 0 }), zh
      ? />31 次没成功，都是上游或 Client 出错</ : />31 failed, all “Upstream or Client error”</);
    assert.match(failures(1, { quota: 1 }), zh
      ? />1 次没成功，额度用完了</ : />1 failed, “Quota used up”</);
    const detail = renderToStaticMarkup(<ProviderPersonDetail person={failed} hourly t={translate} />);
    assert.match(detail, zh ? /text-rose-700[^>]*>失败 3 次/ : /text-rose-700[^>]*>3 failed/);
    assert.match(detail, zh ? /另有 4 次自己取消/ : /4 cancelled/);
    assert.match(detail, zh ? /额度用完了 1/ : /Quota used up 1/);
    const special = list({ ...provider, peopleTotal: 2,
      people: [{ ...person(1), kind: "tokenMarket" }, { ...person(2), kind: "unnamed" }] });
    assert.match(special, zh ? /没记名的网关请求/ : /Gateway requests without a name/);
    assert.match(special, zh ? /Token 市场/ : /Token Market/);
    const rest = list({ ...usage, peopleTotal: 2, peopleRest: { ...emptyGroup, count: 1, failedRequests: 1 } });
    assert.match(rest, zh ? /另外 1 人，没有用量/ : /1 more · No usage/);
    assert.doesNotMatch(special + html + totals + detail, /\{\w+\}/);
    assert.doesNotMatch(special, /@example.org/);
  }
});
