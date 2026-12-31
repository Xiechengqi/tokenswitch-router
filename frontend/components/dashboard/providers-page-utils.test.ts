import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ApiError } from "@/lib/api";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { MarketProvider, MarketProviderDailySupply } from "@/lib/types";
import { forcedRefundCount, forcedRefundText, percent, type Words } from "@/components/market/daily/model";
import { InterruptionTag } from "@/components/market/daily/tag";
import { isSeatLink, marketTarget } from "@/components/market/daily/route";
import {
  actorBoundValue,
  availableShares,
  basisPointsScore,
  dailySupplyHref,
  dailySupplySoldOut,
  downtimeHours,
  filterMarketProviders,
  formatBasisPointScore,
  hasAvailableSupply,
  isFormallyRanked,
  providerLoadError,
  providerMarketFilter,
  rankProgress,
  rowQuality,
  shareSupplyGroups,
  sortedDailySupply,
  standingDowntime,
  tokenSupplyDetail,
  tokenSupplySummary,
} from "./providers-page-utils";

test("private snapshots are hidden synchronously when the authenticated actor changes", () => {
  const snapshot = { actorKey: "buyer-a", value: { balance: 100 } };
  assert.deepEqual(actorBoundValue(snapshot, "buyer-a"), { balance: 100 });
  assert.equal(actorBoundValue(snapshot, "buyer-b"), null);
  assert.equal(actorBoundValue(null, "buyer-a"), null);
});

function provider(
  id: string,
  overrides: Partial<MarketProvider> = {},
): MarketProvider {
  return {
    id,
    displayName: id,
    official: false,
    status: "active",
    rankState: "collecting",
    components: {
      serviceQualityBps: 0,
      effectiveChoiceBps: 0,
      fulfillmentBps: 0,
      supplyBreadthBps: 0,
    },
    independentBuyerCount: 0,
    observationDays: 0,
    inventory: {
      activeShareCount: 0,
      availableShareSeats: 0,
      dailyShareCount: 0,
      dailyAvailableCount: 0,
      tokenShareCount: 0,
      hasTokenMarket: false,
      hostTotal: 0,
      idleHostTotal: 0,
      countryCount: 0,
      appCount: 0,
      hasShareMarket: false,
      hasClientMarket: false,
    },
    quality: {
      shareProbeSuccesses: 0,
      shareProbeTotal: 0,
      shareServiceSeconds: 0,
      shareDownSeconds: 0,
      hostOnlineSamples: 0,
      hostObservedSamples: 0,
      fulfillmentSuccesses: 0,
      fulfillmentTotal: 0,
    },
    performance: { displayOnly: true },

    exploration: false,
    joinedAt: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

test("Provider name and market filters stay orthogonal and preserve server order", () => {
  const rankedShare = provider("Ranked Share", {
    rankState: "ranked",
    rankPosition: 1,
    inventory: {
      ...provider("base").inventory,
      activeShareCount: 1,
      hasShareMarket: true,
    },
  });
  const collectingClient = provider("Collecting Client", {
    inventory: {
      ...provider("base").inventory,
      hostTotal: 2,
      hasClientMarket: true,
    },
  });
  const providers = [rankedShare, collectingClient];

  assert.deepEqual(
    filterMarketProviders(providers, { market: "share" }).map((item) => item.id),
    ["Ranked Share"],
  );
  assert.deepEqual(
    filterMarketProviders(providers, { market: "client", query: "client" }).map((item) => item.id),
    ["Collecting Client"],
  );
  assert.deepEqual(filterMarketProviders(providers, {}), providers);
});

test("basis point scores are clamped and formatted as scores, not percentages", () => {
  assert.equal(basisPointsScore(9_876), 98.76);
  assert.equal(basisPointsScore(11_000), 100);
  assert.equal(basisPointsScore(-1), 0);
  assert.equal(basisPointsScore(undefined), undefined);
  assert.equal(formatBasisPointScore(8_640, "en"), "86.4 / 100");
  assert.equal(formatBasisPointScore(undefined, "en"), "—");
  assert.equal(formatBasisPointScore(8_640, "en").includes("%"), false);
});

const translate = (locale: "en" | "zh-CN") => (key: MessageKey, values?: MessageValues) =>
  interpolate(messages[locale][key], values);
const zh = translate("zh-CN");
const en = translate("en");

test("only public admin and timeout refunds appear on cards, provider rows and standings", () => {
  const claims = { total: 10, sellerRefunds: 4, adminRefunds: 0, timeouts: 1, rejected: 3, medianResponseMs: 80571 };
  assert.equal(forcedRefundCount({ pending: true }), undefined);
  assert.equal(forcedRefundCount({ pending: false }), undefined);
  assert.equal(forcedRefundCount({ ...claims, timeouts: 0 }), 0);
  assert.equal(forcedRefundCount(claims), 1);
  assert.equal(forcedRefundCount({ ...claims, adminRefunds: 2 }), 3);
  for (const t of [zh, en]) {
    for (const count of [undefined, 0]) {
      assert.equal(forcedRefundText(count, t), null);
      assert.equal(forcedRefundText(count, t, "providerStanding"), null);
    }
  }
  for (const count of [1, 3]) {
    const line = `${count} forced refund${count === 1 ? "" : "s"} in 90 days`;
    assert.equal(forcedRefundText(count, en), line);
    assert.equal(forcedRefundText(count, en, "providerStanding"), `${line}. Buyers can see this on the Providers page.`);
    assert.equal(forcedRefundText(count, zh), `90 天内 ${count} 次被判退或超时退款`);
    assert.equal(forcedRefundText(count, zh, "providerStanding"), `90 天内 ${count} 次被判退或超时退款，买家在供应商页能看到。`);
  }
});

test("the score measures activation and the Share record is for reference", () => {
  const counts = { successes: 50, total: 51 };
  assert.equal(zh("providers.fulfillmentValue", counts), "开通成功 50/51");
  assert.equal(en("providers.fulfillmentValue", counts), "50/51 activated");
  assert.equal(zh("providers.quality"), "开通成功");
  assert.equal(en("providers.quality"), "Activated");
  assert.equal(zh("providers.component.fulfillment"), "开通");
  assert.equal(en("providers.component.fulfillment"), "Activation");
  assert.match(zh("providers.method.window.fulfillment", { days: 90 }), /^开通看近 90 天/);
  assert.match(en("providers.method.window.fulfillment"), /^Activation covers/);
  assert.equal(zh("providers.method.recordNote"), "卖家记录里的续订和申诉只展示，不影响评分。");
  assert.equal(en("providers.method.recordNote"), "Renewals and claims in the seller record are shown for reference and do not affect the score.");
  assert.equal(zh("shareMarket.record.scope"), "Share 市场，最近 90 天，只算付费订阅");
  assert.equal(en("shareMarket.record.scope"), "Share Market, last 90 days, paid subscriptions only");
});

function seller(service: number, down: number) {
  const row = provider("seller", { rankState: "ranked", rankPosition: 1, scoreBps: 8040 });
  row.components.serviceQualityBps = 9740;
  row.quality.shareServiceSeconds = service;
  row.quality.shareDownSeconds = down;
  return row;
}

test("paid uptime replaces the row score only when the ranking has enough data", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const text = (row: MarketProvider) => {
      const quality = rowQuality(row, locale);
      return quality && `${translate(locale)(quality.label)} ${quality.value}`;
    };
    assert.equal(text(seller(18_760_100, 1_119_427)), locale === "en" ? "Uptime 94.0%" : "可用 94.0%");
    assert.equal(text(seller(0, 0)), locale === "en" ? "Service quality 97.4 / 100" : "服务质量 97.4 / 100");
    assert.equal(text(provider("collecting")), null);
  }
  assert.equal(rowQuality(seller(86_400, 86_400), "en")?.value, "0.0%");
  assert.equal(zh("providers.uptimeDays", { days: 90 }), "近 90 天可用");
  assert.match(zh("providers.method.window.serviceQuality"), /买家付费期间的可用时长.*。断线会扣分。平台停机和重启造成的断线不算。$/);
  assert.match(en("providers.method.window.serviceQuality"), /Downtime lowers the score\. Downtime caused by the platform itself does not count\.$/);
});

test("seller downtime stays hidden without data and at or above 99.5% uptime", () => {
  for (const standing of [null, seller(0, 0), seller(100_000, 0), seller(100_000, 499), seller(100_000, 500)]) {
    assert.equal(standingDowntime({ standing, downtime: [] }, zh), null);
  }
  assert.ok(standingDowntime({ standing: seller(100_000, 501), downtime: [] }, en));
});

test("seller downtime uses the overall totals and each Share's own denominator in both languages", () => {
  const view = {
    standing: seller(18_760_100, 1_119_427),
    downtime: [{ shareName: "night-pro", serviceSeconds: 3_000_000, downSeconds: 771_840 }],
  };
  assert.deepEqual(standingDowntime(view, zh), {
    summary: "近 90 天买家付费期间断线 311 小时，可用 94.0%。断线会拉低服务质量。",
    shares: ["night-pro · 断 214 小时 · 可用 74.3%"],
  });
  assert.match(standingDowntime(view, en)!.summary, /311 hours.*94.0%/);
  assert.deepEqual(standingDowntime(view, en)!.shares, ["night-pro · Down for 214 hours · 74.3% uptime"]);
  assert.equal(zh("providerStanding.downtimeHint"), "几个买家同时受影响时分别计算。平台停机和重启造成的断线不算，买家照样退款。");
  assert.equal(en("providerStanding.downtimeHint"), "Each affected buyer counts separately. Downtime caused by the platform does not count here. Buyers are still refunded.");
  assert.equal(zh("providerStanding.viewListings"), "查看挂售");
  assert.equal(en("providerStanding.viewListings"), "View listings");
  assert.equal(downtimeHours(59, zh), "不到 1 小时");
  assert.equal(downtimeHours(3599, en), "less than 1 hour");
  assert.equal(downtimeHours(3600, en), "1 hour");
  assert.equal(downtimeHours(5400, zh), "2 小时");
});

test("formal rank presentation fails closed when rank fields disagree", () => {
  assert.equal(isFormallyRanked(provider("ranked", {
    rankState: "ranked",
    rankPosition: 1,
    scoreBps: 8_640,
  })), true);
  assert.equal(isFormallyRanked(provider("collecting", {
    rankState: "collecting",
    rankPosition: 1,
    scoreBps: 8_640,
  })), false);
  assert.equal(isFormallyRanked(provider("missing score", {
    rankState: "ranked",
    rankPosition: 1,
  })), false);
  assert.equal(isFormallyRanked(provider("invalid score", {
    rankState: "ranked",
    rankPosition: 1,
    scoreBps: 10_001,
  })), false);
});

test("available-only follows the selected market and search matches the shown name", () => {
  const base = provider("base").inventory;
  const fullShareIdleHost = provider("Official Provider", {
    official: true,
    inventory: { ...base, activeShareCount: 1, hasShareMarket: true, hostTotal: 1, idleHostTotal: 1, hasClientMarket: true },
  });
  const openShare = provider("Open Share", {
    inventory: { ...base, activeShareCount: 1, availableShareSeats: 2, hasShareMarket: true },
  });
  assert.equal(hasAvailableSupply(fullShareIdleHost, "share"), false);
  assert.equal(hasAvailableSupply(fullShareIdleHost, "client"), true);
  assert.equal(hasAvailableSupply(fullShareIdleHost), true);
  const providers = [fullShareIdleHost, openShare];
  assert.deepEqual(
    filterMarketProviders(providers, { market: "share", availableOnly: true }).map((item) => item.id),
    ["Open Share"],
  );
  assert.deepEqual(
    filterMarketProviders(providers, {
      query: "官方",
      nameOf: (item) => (item.official ? "官方供应商" : item.displayName),
    }).map((item) => item.id),
    ["Official Provider"],
  );
});

test("the market filter from the address falls back to every market", () => {
  assert.equal(providerMarketFilter("share"), "share");
  assert.equal(providerMarketFilter("token"), "token");
  assert.equal(providerMarketFilter("client"), "client");
  assert.equal(providerMarketFilter("hosts"), "all");
  assert.equal(providerMarketFilter(null), "all");
});

test("Token summaries and details distinguish accepting orders from listed Shares in both languages", () => {
  const base = { ...provider("seller").inventory, hasTokenMarket: true, tokenShareCount: 4 };
  for (const ready of [3, 1, 0, undefined]) {
    const inventory = { ...base, tokenReadyCount: ready };
    const seller = provider("seller", { inventory });
    const cn = tokenSupplySummary(inventory, zh);
    const us = tokenSupplySummary(inventory, en);
    assert.equal(cn.available, ready ?? 4);
    assert.equal(us.available, ready ?? 4);
    assert.equal(cn.label, ready == null ? "Token · 4 个" : `Token · ${ready} 个能接单`);
    assert.equal(us.label, ready == null ? "Token · 4 listed" : `Token · ${ready} accepting orders`);
    assert.equal(tokenSupplyDetail(inventory, zh), ready == null
      ? "4 个 Share 在 Token 市场挂售。由系统分配卖家。"
      : `4 个 Share 在 Token 市场挂售，${ready} 个现在能接单。由系统分配卖家。`);
    assert.equal(tokenSupplyDetail(inventory, en), ready == null
      ? "Shares on the Token market · 4. The system picks a seller for each request."
      : `4 Shares on the Token market, ${ready} accepting orders now. The system picks a seller for each request.`);
    assert.equal(hasAvailableSupply(seller, "token"), ready !== 0);
    assert.equal(hasAvailableSupply(seller), ready !== 0);
    assert.deepEqual(filterMarketProviders([seller], { market: "token" }), [seller]);
    assert.deepEqual(filterMarketProviders([seller], { market: "token", availableOnly: true }), ready === 0 ? [] : [seller]);
  }
  const single = { ...base, tokenShareCount: 1, tokenReadyCount: 1 };
  assert.equal(tokenSupplyDetail(single, en), "1 Share on the Token market, 1 accepting orders now. The system picks a seller for each request.");
  assert.equal(tokenSupplyDetail(single, zh), "1 个 Share 在 Token 市场挂售，1 个现在能接单。由系统分配卖家。");
});

test("daily and Token supplies filter independently, including sold-out daily offers", () => {
  const base = provider("base").inventory;
  const daily = provider("daily", {
    inventory: { ...base, hasShareMarket: true, dailyShareCount: 2, dailyAvailableCount: 1 },
  });
  const token = provider("token", {
    inventory: { ...base, hasTokenMarket: true, tokenShareCount: 2 },
  });
  const both = provider("both", {
    inventory: { ...token.inventory, hasShareMarket: true, dailyShareCount: 1 },
  });
  const sellers = [daily, token, both];
  assert.deepEqual(filterMarketProviders(sellers, { market: "token" }), [token, both]);
  assert.deepEqual(filterMarketProviders(sellers, { market: "share" }), [daily, both]);
  assert.deepEqual(filterMarketProviders(sellers, { market: "share", availableOnly: true }), [daily]);
  assert.deepEqual(filterMarketProviders(sellers, { market: "client" }), []);
  assert.equal(hasAvailableSupply(both, "token"), true);
  assert.equal(availableShares({ ...daily.inventory, availableShareSeats: 2 }), 3);
});

const offer: MarketProviderDailySupply = {
  id: "offer-1",
  shareName: "Studio",
  providerIdentity: null,
  totalDailyUsd: 100,
  availableDailyUsd: 30,
  minDailyUsd: 15,
  rateMilli: 100,
  whole: false,
  available: true,
  uptimeMilli: null,
  steady: true,
};

test("the shop's interruption tag follows the server flag and displays both languages", () => {
  const tag = (steady: boolean, w: Words) => renderToStaticMarkup(createElement(InterruptionTag, { steady, w }));
  assert.match(tag(false, (zh) => zh), /bg-amber-100.*常中断/);
  assert.match(tag(false, (_, en) => en), /Often down/);
  assert.equal(tag(true, (zh) => zh), "");
  assert.equal(`${zh("providers.uptimeDays", { days: 7 })} ${percent(820)}`, "近 7 天可用 82.0%");
});

test("buyable offers come first, steady before often down, then cheapest first", () => {
  const sold = { ...offer, available: false, rateMilli: 10 };
  const down = { ...offer, steady: false, uptimeMilli: 820, rateMilli: 40 };
  const items = [down, { ...sold, rateMilli: 20 }, { ...offer, rateMilli: 200 }, sold, offer, { ...down, rateMilli: 30 }];
  assert.deepEqual(sortedDailySupply(items).map((item) => item.rateMilli), [100, 200, 30, 40, 10, 20]);
  assert.deepEqual(sortedDailySupply([{ ...offer, rateMilli: 60, burnMilli: 2000 }, offer]).map((item) => item.rateMilli), [100, 60]);
  assert.equal(dailySupplyHref(sold), null);
  assert.equal(dailySupplySoldOut(sold), false);
  assert.equal(dailySupplySoldOut({ ...sold, availableDailyUsd: 10 }), true);
});

test("daily links select the minimum, all remaining quota for a small remainder, or a whole Share", () => {
  for (const [left, whole, amount] of [[30, false, 15], [25, false, 25], [15, false, 15], [10, true, 10]] as const) {
    const href = dailySupplyHref({ ...offer, whole, availableDailyUsd: left, minDailyUsd: whole ? 10 : 15 });
    assert.ok(href);
    const url = new URL(href, "https://example.org");
    assert.equal(url.pathname, "/share-market/");
    assert.equal(isSeatLink(url.searchParams), false);
    const target = marketTarget(url.searchParams);
    assert.equal(target.offer, offer.id);
    assert.equal(target.dailyUsd, amount);
    assert.equal(target.whole, whole);
  }
});

test("rank progress reports each threshold separately", () => {
  const progress = rankProgress(
    provider("collecting", { independentBuyerCount: 1, observationDays: 27 }),
    { minimumIndependentBuyers: 3, minimumObservationDays: 7 },
  );
  assert.deepEqual(progress.buyers, { count: 1, min: 3, met: false });
  assert.deepEqual(progress.days, { count: 27, min: 7, met: true });
});

test("coded Router errors map to page states", () => {
  assert.equal(providerLoadError(new ApiError(503, "x", "provider_rank_not_ready")), "notReady");
  assert.equal(providerLoadError(new ApiError(404, "x", "provider_not_found")), "notFound");
  assert.equal(providerLoadError(new ApiError(500, "x")), "generic");
  assert.equal(providerLoadError(new Error("offline")), "generic");
});

test("Share supply collapses into one logo group per provider family in catalog order", () => {
  const identity = (category: string) => ({ schemaVersion: 1, category, displayName: category, catalogVersion: "fixture" });
  const row = (listingId: string, availableSeats: number, category?: string) => ({
    listingId,
    shareName: listingId,
    apps: [],
    providerIdentity: category ? identity(category) : undefined,
    availableSeats,
    totalSeats: 3,
  });
  assert.deepEqual(
    shareSupplyGroups([row("a", 1, "openai"), row("b", 0, "anthropic"), row("c", 2, "openai"), row("d", 1)]),
    [
      { category: "anthropic", shares: 1, availableSeats: 0 },
      { category: "openai", shares: 2, availableSeats: 3 },
      { category: "unknown", shares: 1, availableSeats: 1 },
    ],
  );
  assert.deepEqual(shareSupplyGroups([]), []);
});
