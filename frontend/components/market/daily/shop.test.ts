import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement, type ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AuthProvider } from "@/components/auth/auth-provider";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { interpolate, messages } from "@/lib/i18n-all";
import { tokenStat } from "../guide/use-market-guide";
import { HOUR, planName, WHOLE, type Item, type Policy, type Words } from "./model";
import { Shop, whyNot } from "./shop";
import { compactSpeed, isEmptyShop, mobileStats } from "./shop-summary";
import { toolsFor } from "./tools";

const policy: Policy = {
  version: 1, salesEnabled: true, minDailyUsd: 15, maxBuyers: 10, maxParallel: 10,
  outageMinutes: 10, outageFailures: 3, trialUsdMicros: 1_000_000, trialHours: 2,
};
const offer: Item = {
  id: "example", shareName: "Sunny", appType: "codex", providerType: "codex_oauth", providerIdentity: null,
  subscriptionLevel: "Pro", models: ["gpt-5.1"], fixedModel: null, allowSevenDays: true, trial: true,
  totalDailyUsd: 200, availableDailyUsd: 125, soldParts: [75], minDailyUsd: 15, rateMilli: 22,
  maxBuyers: 10, maxParallel: 10, whole: false, capacity: null, privateDays: 0, steady: true,
  uptimeMilli: 980, uptimeDays: [1000, 990, 950, 960, 990, 990, 980], blockedReason: null, own: false, subscriptionId: null,
  speed: { model: "gpt-5.1", firstMsP50: 100, successMilli: 1000, tokensPerSecP50: 30, samples: 42, slow: false },
};
const source = { custom: true, name: "Seller label", verification: null } as const;

function renderShop(items: Item[], props: Partial<ComponentProps<typeof Shop>> = {}) {
  const noop = () => {};
  const shop = createElement(Shop, {
    data: { policy, items }, loading: false, refresh: noop, tool: "", pickTool: noop, keepLinked: true,
    whole: false, wanted: 30, recruiting: 0, openPools: noop,
    want: noop, rentWhole: noop, buy: noop, tryOut: noop, openMine: noop, ...props,
  });
  return renderToStaticMarkup(createElement(LocaleProvider, { children: createElement(AuthProvider, { children: shop }) }));
}

test("sold-out explanations distinguish a small remainder, no quota and whole rentals", () => {
  for (const [left, whole, zh, en] of [
    [10, false, "只剩 $10/天，不够最低 $15/天", "Only $10 a day left, below the $15 minimum"],
    [0, false, "已售完", "Sold out"],
    [0, true, "已租出", "Rented"],
  ] as const) {
    const item = { ...offer, whole, availableDailyUsd: left, blockedReason: "sold_out" };
    assert.equal(whyNot(item, 30, cn => cn, String), zh);
    assert.equal(whyNot(item, 30, (_, english) => english, String), en);
  }
});

test("the desktop uptime stays on one line and matches its accessible label", () => {
  const item = { ...offer, uptimeMilli: 825 };
  for (const [listing, text] of [
    [{ ...item, watchedMs: 10 * HOUR - 1 }, "82.5% over 9 h"],
    [{ ...item, watchedMs: 24 * HOUR }, "82.5%"],
    [item, "82.5%"],
    [{ ...item, watchedMs: HOUR - 1, uptimeMilli: null }, "New"],
  ] as const) {
    const html = renderShop([listing]);
    assert.ok(html.includes(`aria-label="Uptime over 7 days: ${text}"`));
    assert.ok(html.includes(`>${text}</span>`));
    assert.match(html, /<span class="[^"]*whitespace-nowrap[^"]*">(?:82\.5%[^<]*|New)<\/span>/);
  }
});

test("only a successfully loaded, completely empty catalog replaces the shop", () => {
  const empty = { data: { policy, items: [] } };
  assert.ok(isEmptyShop(empty));
  assert.ok(!isEmptyShop({}));
  assert.match(renderShop([], { loading: true }), /Nobody is renting out daily quota/);
  assert.doesNotMatch(renderShop([], { data: undefined, loading: true }), /Nobody is renting out daily quota/);
  assert.ok(!isEmptyShop({ ...empty, error: "offline" }));
  for (const item of [offer, { ...offer, whole: true }, { ...offer, blockedReason: "sold_out" }]) {
    assert.ok(!isEmptyShop({ data: { policy, items: [item] } }));
    assert.match(renderShop([item]), /aria-label="Sort"/);
  }
  const html = renderShop([]);
  assert.match(html, /Nobody is renting out daily quota/);
  assert.match(html, /Claude[\s\S]*ChatGPT[\s\S]*Gemini[\s\S]*Grok/);
  assert.match(html, /Notify me once when I can buy \$30 of quota per day/);
  assert.match(html, /href="\?view=selling"/);
  assert.doesNotMatch(html, /daily-quota|aria-label="Sort"|Available now|Common amounts/);
  const groups = renderShop([], { recruiting: 2, data: { policy: { ...policy, minDailyUsd: 60 }, items: [] } });
  assert.match(groups, /Available now[\s\S]*2 groups are looking for buyers/);
  assert.doesNotMatch(groups, /\$15|\$30|Token Market/);
  assert.match(groups, /buy \$60 of quota per day/);
});

test("the empty shop only suggests an open Token Market with available models", () => {
  const zh: Words = (text) => text;
  const guide = { token: { open: true, models: 3, lowestPpm: 250_000 }, share: null, client: null, families: [] };
  assert.equal(tokenStat(undefined, zh, "share"), "");
  for (const token of [null, { ...guide.token, open: false }, { ...guide.token, models: 0 }])
    assert.equal(tokenStat({ ...guide, token }, zh, "share"), "");
  assert.equal(tokenStat(guide, zh), "2.5 折起 · 3 个模型可用");
  assert.equal(tokenStat(guide, zh, "share"), "3 个模型可用 · 最低 2.5 折起");
  assert.equal(tokenStat({ ...guide, token: { ...guide.token, lowestPpm: null } }, zh, "share"), "3 个模型可用");
});

function row(over: Partial<Item> = {}, { open = false, tool = "" } = {}, ...others: Item[]) {
  const item = { ...offer, ...over };
  const html = renderShop([item, ...others], {
    tool, linkedOffer: open ? item.id : undefined, whole: item.whole, wanted: item.whole ? WHOLE : 30,
  });
  const listing = html.match(/<li\b[\s\S]*?<\/li>/)?.[0];
  assert.ok(listing);
  assert.ok(listing.includes(`aria-expanded="${open}"`));
  assert.ok(listing.includes(`aria-controls="daily-${item.id}"`));
  return listing;
}

test("the row keeps one warning with its count and a link opens all details", () => {
  const now = Date.now();
  const item: Partial<Item> = {
    source, fixedModel: "gpt-5.1", webSearchPricePicos: "30000000000", steady: false, privateDays: 2,
    speed: { ...offer.speed!, slow: true }, burnMilli: 2000,
    usageComparison: { model: "gpt-5.1", hidden: null, inputHigh: true, outputHigh: false, ratio: 2 },
    officialLimits: {
      state: "tight", runsOutMs: null, observedMs: now,
      windows: [{ name: "five_hour", usedMilli: 940, resetsAtMs: now + HOUR }],
    },
    maintenance: { startMs: now + HOUR, endMs: now + 2 * HOUR, reason: "upgrade" },
    sellerRecord: { sellingDays: 10, deliveredDays: 8, renewals: null,
      claims: { total: 1, sellerRefunds: 0, adminRefunds: 0, timeouts: 1, rejected: 0, medianResponseMs: null } },
  };
  const closed = row(item);
  assert.match(closed, />Often down</);
  assert.match(closed, />\+5</);
  assert.match(closed, /5 more warnings in details/);
  assert.doesNotMatch(closed, /Web search|One model|Seller label|Maintenance|official 5-hour|Used privately|refund in 90 days|of quota covers/);
  const opened = row(item, { open: true });
  assert.match(opened, /id="daily-example"/);
  const details = opened.slice(opened.indexOf('id="daily-example"'));
  for (const text of [
    "Sunny", "Seller’s name: Seller label", "Web search", "One model", "GPT-5.1", "Often down",
    "of quota covers", "official 5-hour limit", "Maintenance", "Used privately on 2 days",
    "1 forced refund in 90 days", "Seller record", "Slower than peers", "Listed", "in practice",
  ]) assert.ok(details.includes(text), text);
  for (const { name } of toolsFor(offer).filter((one) => one.fits)) assert.ok(details.includes(name), name);
  assert.match(row({ sellerRecord: item.sellerRecord }), />1 refund in 90 days</);
  assert.doesNotMatch(row({ maintenance: { ...item.maintenance!, startMs: now + 73 * HOUR, endMs: now + 74 * HOUR } }), /Maintenance/);
});

test("the public seller appears only inside the open offer details", () => {
  const sellerRecord = { sellingDays: 5, deliveredDays: 3, renewals: null, claims: { pending: false } };
  const sellerProfile = { id: "mp_maple", displayName: "Maple", official: false };
  const item = { sellerRecord, sellerProfile };
  assert.equal(row(item), row({ sellerRecord }));
  const opened = row(item, { open: true });
  const split = opened.indexOf('id="daily-example"');
  assert.ok(split > 0);
  assert.doesNotMatch(opened.slice(0, split), /Maple|mp_maple/);
  assert.match(opened.slice(split), /Seller record.*mp_maple.*Maple/);
});

test("tool icons have names, stop at three and disappear once a tool is picked", () => {
  const tools = toolsFor(offer).filter((one) => one.fits);
  const icons = (html: string) => tools.filter(({ name }) => html.includes(`aria-label="${name}"`));
  const all = row();
  assert.ok(tools.length > 3);
  assert.deepEqual(icons(all), tools.slice(0, 3));
  assert.ok(all.includes(`${tools.length} total`));
  const warning = row({ steady: false });
  assert.deepEqual(icons(warning), tools.slice(0, 3));
  assert.match(warning, /max-xl:hidden[^"]*"><span class="sr-only">Works in</);
  const selected = row({}, { tool: "codex" });
  assert.deepEqual(icons(selected), []);
  assert.ok(!selected.includes(`${tools.length} total`));
  assert.match(row({}, { tool: "claude-code", open: true }), /Not for Claude Code/);
});

test("a shared offer keeps the tool warning outside the details, even when unavailable", () => {
  const summary = (over: Partial<Item>) => {
    const linked = row(over, { tool: "claude-code", open: true });
    const details = linked.indexOf('id="daily-example"');
    assert.ok(details > 0);
    assert.match(linked.slice(details), /Not for Claude Code\./);
    return linked.slice(0, details);
  };
  const guest = summary({ steady: false, privateDays: 2 });
  assert.match(guest, />Not for Claude Code<[\s\S]*>\+2</);
  assert.match(guest, /2 more warnings in details/);
  assert.doesNotMatch(guest, /Often down|Used privately/);
  assert.match(summary({ blockedReason: "share_offline" }), /Offline right now[\s\S]*>Not for Claude Code</);
  const limited = summary({ availableDailyUsd: 15, rateMilli: 34, steady: false });
  assert.match(limited, /Only \$15 a day left[\s\S]*>Not for Claude Code<[\s\S]*>\+1</);
  assert.match(limited, />Make it \$15 a day, \$15\.30<\/button>/);
  assert.doesNotMatch(row({}, { tool: "codex", open: true }), /Not for Codex/);
});

test("a seller cannot name a custom source as an official account", () => {
  const custom = { ...offer, source, fixedModel: "gpt-5.1" };
  assert.equal(planName(custom, (zh) => zh), "自定义来源 · GPT-5.1");
  assert.match(row(custom), />Custom source · GPT-5\.1<\/strong>/);
  assert.doesNotMatch(row(custom), /Seller label/);
});

test("daily, whole, own and subscribed offers keep their actions in keyboard order", () => {
  const daily = row();
  assert.match(daily, /\$19\.80/);
  assert.match(daily, /7 days \$4\.62/);
  assert.match(daily, />Details[\s\S]*>Try \$1<\/button>[\s\S]*>Buy<\/button>/);
  const whole = row({ whole: true, minDailyUsd: WHOLE, totalDailyUsd: WHOLE, availableDailyUsd: WHOLE,
    soldParts: [], trial: false, allowSevenDays: false, capacity: { dailyUsd: 85, observedMs: 0, usedMilli: 0, windowDays: 7 } });
  assert.match(whole, /~\$85\/day/);
  assert.match(whole, />Rent<\/button>/);
  assert.doesNotMatch(whole, /Try \$|7 days \$|You take/);
  const own = row({ own: true });
  const subscribed = row({ subscriptionId: "mine" });
  assert.match(own, />Yours</);
  assert.match(subscribed, />Subscribed<\/button>/);
  for (const html of [own, subscribed]) assert.doesNotMatch(html, />Buy<|Try \$|You take/);
});

test("the desktop lowest label precedes the 30-day price and leaves the weekly discount together", () => {
  const lowest = row({}, {}, { ...offer, id: "second", rateMilli: 34 });
  assert.match(lowest, /hidden [^"]*lg:inline[^"]*">Lowest<\/span><b[^>]*>\$19\.80<\/b>/);
  assert.match(lowest, />7 days \$4\.62<\/span><span[^>]*>97\.8% off<\/span>/);
  assert.doesNotMatch(row(), />Lowest</);
});

test("unavailable rows keep the reason and the applicable action, with the same details", () => {
  const limited = row({ availableDailyUsd: 20 }, { open: true });
  assert.match(limited, /Only \$20 a day left/);
  assert.match(limited, />Make it \$20 a day, \$13\.20<\/button>/);
  assert.match(limited, /id="daily-example"[\s\S]*Request performance[\s\S]*Works in/);
  assert.doesNotMatch(limited, />Buy<|Try \$|You take|What you get/);
  assert.match(row({ blockedReason: "share_offline" }), /Offline right now/);
  assert.match(row({ blockedReason: "not_for_you", access: { status: "apply" } }), /approves buyers first[\s\S]*Ask to buy/);
  assert.match(row({ blockedReason: "not_for_you", access: { status: "requested", id: "req", revision: 1 } }), /Request sent[\s\S]*Withdraw request/);
  assert.match(row({ blockedReason: "share_offline", subscriptionId: "mine" }), />Subscribed<\/button>/);
  assert.match(row({ blockedReason: "share_offline", own: true }), /<span class="[^"]*lg:justify-self-end[^"]*">Yours<\/span>/);
});

test("compact desktop speed prefers the first token and falls back to success, including zero", () => {
  for (const lang of ["zh-CN", "en"] as const) {
    const zh = lang === "zh-CN";
    const w: Words = (a, b) => zh ? a : b;
    const speed = (firstMsP50: number | null, successMilli: number | null) =>
      compactSpeed({ ...offer.speed!, firstMsP50, successMilli }, w, (key, values) => interpolate(messages[lang][key], values));
    assert.equal(speed(100, 1000), zh ? "首字 0.1 秒" : "First token 0.1 s");
    assert.equal(speed(null, 998), zh ? "成功 99.8%" : "99.8% success");
    assert.equal(speed(null, 0), zh ? "成功 0%" : "0% success");
    assert.equal(speed(null, null), null);
  }
  const listing = row();
  assert.match(listing, /xl:hidden[^"]*">First token 0\.1 s</);
  assert.match(listing, />100% success · First token 0\.1 s</);
});

test("mobile stats join only available figures in both languages", () => {
  for (const lang of ["zh-CN", "en"] as const) {
    const zh = lang === "zh-CN";
    const w: Words = (a, b) => zh ? a : b;
    const stats = (over: Partial<Item>) => mobileStats({ ...offer, ...over }, w, (key, values) => interpolate(messages[lang][key], values));
    const left = zh ? "剩 $125/天" : "$125/day left";
    const first = zh ? "首字 0.1 秒" : "0.1 s first token";
    assert.equal(stats({}), `${left} · 98.0% · ${first}`);
    assert.equal(stats({ uptimeMilli: null }), `${left} · ${first}`);
    assert.equal(stats({ speed: null }), `${left} · 98.0%`);
    assert.equal(stats({ speed: { ...offer.speed!, firstMsP50: null } }), `${left} · 98.0%`);
    assert.equal(stats({ whole: true, speed: null, uptimeMilli: 0 }), "0.0%");
    assert.equal(stats({ whole: true, uptimeMilli: null, speed: null }), "");
  }
});

test("a rental pause keeps offers and details visible but disables buying and trials", () => {
  const render = (rentalsPaused: boolean) => renderShop([offer], { data: { policy, items: [offer], rentalsPaused } });
  const paused = render(true);
  assert.match(paused, /Sunny/);
  assert.match(paused, /<button[^>]*disabled[^>]*>Buy<\/button>/);
  assert.match(paused, /<button[^>]*disabled[^>]*>Try /);
  assert.doesNotMatch(render(false), /<button[^>]*disabled[^>]*>(Buy|Try)/);
});
