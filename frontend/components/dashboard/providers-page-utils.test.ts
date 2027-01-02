import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import React, { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { regionForMessageKey, routeMessageRegions } from "@/lib/i18n";
import { interpolate, messages, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { SellerRentalRecord } from "@/lib/online-client-market";
import { providerRankMessagesEn, providerRankMessagesZh } from "@/lib/provider-rank-messages";
import type { MarketProvider, MarketProviderClientOffer, MarketProviderDailySupply, MarketProviderOffers, MarketProviderRankGeneration, MyMarketProvider } from "@/lib/types";
import { choices, cost, forcedRefundCount, forcedRefundText, money, percent, type Words } from "@/components/market/daily/model";
import { InterruptionTag } from "@/components/market/daily/tag";
import { isSeatLink, marketTarget } from "@/components/market/daily/route";
import { ClientSellerRecord } from "./client-market/seller-record-block";
import { RankMark } from "./provider-rank-parts";
import { ProviderStandingCard } from "./provider-standing-card";
import { ProviderClientSupply, ProviderDetailDialog, ProviderRankRow } from "./providers-page";
import {
  actorBoundValue,
  availableShares,
  basisPointsScore,
  buyerCountText,
  canReuseProviderOffers,
  clientOfferText,
  clientReclaimText,
  dailySupplyHref,
  dailySupplySoldOut,
  dailySupplySummary,
  dailySupplyTitle,
  downtimeHours,
  filterMarketProviders,
  formatBasisPointScore,
  hasAvailableSupply,
  isFormallyRanked,
  providerClientRecord,
  providerLoadError,
  providerMarketFilter,
  providerResults,
  providerSort,
  providerSupplySummary,
  rankProgress,
  rowQuality,
  shareSupplyGroups,
  showExploration,
  sortedDailySupply,
  standingDowntime,
  tokenSupplyDetail,
  tokenSupplySummary,
  writeProviderSort,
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

test("buyer counts distinguish missing data, free and paid buyers without repeating the total in detail", () => {
  for (const [count, paid, chinese, english, detailZh, detailEn] of [
    [3, 0, "3 个买家，都未付费", "3 buyers, none paid", "3，都未付费", "3, none paid"],
    [12, 5, "12 个买家，5 个付费", "12 buyers, 5 paid", "12，5 个付费", "12, 5 paid"],
    [8, 8, "8 个买家，都付费", "8 buyers, all paid", "8，都付费", "8, all paid"],
    [3, undefined, "3 个买家", "3 buyers", "3", "3"],
    [1, 1, "1 个买家，已付费", "1 buyer, paid", "1，已付费", "1, paid"],
    [1, 0, "1 个买家，未付费", "1 buyer, not paid", "1，未付费", "1, not paid"],
    [1, undefined, "1 个买家", "1 buyer", "1", "1"],
    [0, 0, "0 个买家", "0 buyers", "0", "0"],
  ] as const) {
    const row = provider("seller", { independentBuyerCount: count });
    if (paid != null) row.quality.paidBuyerCount = paid;
    assert.equal(buyerCountText(row, zh), chinese);
    assert.equal(buyerCountText(row, en), english);
    assert.equal(buyerCountText(row, zh, "detail"), detailZh);
    assert.equal(buyerCountText(row, en, "detail"), detailEn);
  }
});

for (const locale of ["zh-CN", "en"] as const) {
  test(`rank marks, rows, details and account standings use the published total in ${locale}`, ctx => {
    const chinese = locale === "zh-CN";
    const t = translate(locale);
    const label = chinese ? "暂不排名" : "Not ranked yet";
    const hint = chinese ? "只有 1 家达到排名条件，没有可比的对象，所以不显示名次。综合评分照常计算。"
      : "Only one supplier meets the ranking conditions, so there is nothing to compare it with. Its score is still calculated.";
    const ownHint = chinese ? "目前只有你达到排名条件，还没有可比的，所以不显示名次。"
      : "You are the only supplier that meets the ranking conditions, so no position is shown yet.";
    const total = chinese ? "共 2 家" : "of 2";
    const change = t("providers.rankChange.up", { count: 1 });
    const row = provider("Maple", { rankState: "ranked", rankPosition: 1, rankChange: 1, scoreBps: 6640, independentBuyerCount: 3 });
    row.quality.paidBuyerCount = 0;
    assert.ok(isFormallyRanked(row));
    const collecting = provider("Pine", { independentBuyerCount: 1 });
    assert.deepEqual(filterMarketProviders([row, collecting], {}), [row, collecting]);

    // Seed the server render with the chosen locale and the account response, without a fetch.
    const useState = React.useState;
    let account: MyMarketProvider | undefined;
    ctx.mock.method(React, "useState", (initial: unknown) => {
      if (initial === null && account) {
        const view = account;
        account = undefined;
        return useState(view);
      }
      return useState(initial === "en" ? locale : initial);
    });
    const render = (children: ReactElement) => renderToStaticMarkup(createElement(LocaleProvider, { children }));
    for (const rankedCount of [1, 2, undefined]) {
      const generation: MarketProviderRankGeneration = {
        id: "published", algorithmVersion: "provider-rank-v5", publishedAt: row.joinedAt, stale: false,
        weights: { serviceQuality: 45, effectiveChoice: 30, fulfillment: 15, supplyBreadth: 10 },
        minimumIndependentBuyers: 3, minimumObservationDays: 7, rankedCount,
      };
      const mark = render(createElement(RankMark, { provider: row, rankedCount, inline: true }));
      const listRow = (item: MarketProvider) => render(createElement(ProviderRankRow, {
        provider: item, generation, summaryItems: [], sort: "rank", onOpen() {},
      }));
      const list = listRow(row);
      const detail = render(createElement(ProviderDetailDialog, {
        providerId: row.id, summary: row, generation, detail: null, loading: false, error: "", onClose() {},
      }));
      account = {
        profile: { ...row, defaultDisplayName: "Supplier" }, standing: row, generation,
        downtime: [], displayNameMinChars: 2, displayNameMaxChars: 32,
      };
      const own = render(createElement(ProviderStandingCard));
      for (const html of [mark, list, detail, own]) {
        assert.equal(html.includes(label), rankedCount === 1);
        assert.equal(html.replace(/<[^>]*>/g, "").includes("#1"), rankedCount !== 1);
        assert.equal(html.includes("bg-gradient-to-br"), rankedCount !== 1);
        assert.equal(html.includes(change), rankedCount !== 1);
      }
      for (const html of [list, detail, own]) assert.ok(html.includes("66.4 / 100"));
      for (const html of [detail, own]) assert.equal(html.includes(total), rankedCount === 2);
      assert.equal(detail.includes(hint), rankedCount === 1);
      assert.equal(own.includes(ownHint), rankedCount === 1);
      assert.ok(detail.includes(t("providers.component.effectiveChoice")));
      assert.ok(detail.includes(chinese ? ">3，都未付费<" : ">3, none paid<"));
      assert.ok(list.includes(chinese ? ">3 个买家，都未付费<" : ">3 buyers, none paid<"));
      const pending = listRow(collecting);
      assert.ok(pending.includes(t("providers.collecting")));
      assert.ok(pending.includes(t("providers.progress.buyers", { count: 1, min: 3 })));
      assert.ok(!pending.includes(label) && !pending.includes(buyerCountText(collecting, t)));
    }
  });
}

test("the effective choice explanation and ranking copy agree in both provider catalogs", () => {
  assert.match(zh("providers.method.window.effectiveChoice"), /买家少时这一项会很低，不代表服务差。$/);
  assert.match(en("providers.method.window.effectiveChoice"), /This stays low while there are few buyers\. It does not mean poor service\.$/);
  for (const [locale, source] of [["en", providerRankMessagesEn], ["zh-CN", providerRankMessagesZh]] as const) {
    for (const key of Object.keys(source) as Array<keyof typeof source>) {
      if (/\.buyers\.|\.onlyRanked|\.rankTotal|\.window\.effectiveChoice/.test(key)) {
        assert.equal(messages[locale][key], source[key], key);
        assert.equal(regionForMessageKey(key), "providers");
      }
    }
  }
});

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

test("Client reclaims use the published counts in both languages and disappear on older snapshots", () => {
  const counts = { reclaimed: 7, rentals: 12 };
  for (const t of [zh, en]) {
    assert.equal(clientReclaimText(undefined, t), null);
    assert.equal(clientReclaimText(undefined, t, "providerStanding"), null);
  }
  assert.equal(clientReclaimText(counts, zh), "90 天内租出 Client 12 次，中途收回 7 次");
  assert.equal(clientReclaimText(counts, en), "Ended 7 of 12 Client rentals early in 90 days");
  assert.equal(clientReclaimText(counts, zh, "providerStanding"), "90 天内租出 Client 12 次，中途收回 7 次。买家在供应商页能看到。");
  assert.equal(clientReclaimText(counts, en, "providerStanding"), "Ended 7 of 12 Client rentals early in 90 days. Buyers can see this on the Providers page.");
});

test("provider detail shows the live Client record without a second card and only highlights frequent reclaims", () => {
  const render = (clientRecord?: SellerRentalRecord, hasClientMarket = true) => {
    const inventory = { ...provider("p").inventory, hasClientMarket };
    const record = providerClientRecord({ inventory, clientRecord });
    return renderToStaticMarkup(createElement(LocaleProvider, { children: createElement(ClientSellerRecord, { record, inline: true }) }));
  };
  const fresh: SellerRentalRecord = {
    everRented: false, rentals: 0, active: 0, reclaimed: 0, violationClaimed: 0,
    longestDays: null, medianDays: null, medianReclaimHours: null, frequentReclaims: false,
  };
  const calm = { ...fresh, everRented: true, rentals: 1, active: 1 };
  const frequent = { ...calm, rentals: 12, reclaimed: 7, violationClaimed: 5, medianReclaimHours: 9, frequentReclaims: true };
  assert.equal(render(), "");
  assert.equal(render(frequent, false), "");
  assert.equal(render(fresh).replace(/<[^>]*>/g, ""), "Never rented");
  assert.match(render(calm), /Reclaimed early<\/dt><dd[^>]*>0<\/dd>/);
  assert.doesNotMatch(render(calm), /text-amber/);
  const html = render(frequent);
  assert.doesNotMatch(html, /\bborder\b/);
  assert.match(html, /Rental record.*Last 90 days.*Rentals.*>12</);
  assert.match(html, /Reclaimed early<\/dt><dd[^>]*><span class="text-amber-800">7 \(5 called a tenant violation\)<\/span>/);
  assert.match(html, /Usual use before a reclaim.*9 hours/);
  assert.ok(html.replaceAll("&#x27;", "'").includes(en("clientMarket.record.note")));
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
  models: [],
  fixedModel: null,
  subscriptionLevel: null,
  monthlyUnits: "388800000",
  totalDailyUsd: 100,
  availableDailyUsd: 30,
  minDailyUsd: 15,
  rateMilli: 100,
  whole: false,
  available: true,
  uptimeMilli: null,
  steady: true,
};

for (const locale of ["zh-CN", "en"] as const) {
  test(`daily supply in provider details hides the amount only when sold out in ${locale}`, ctx => {
    const useState = React.useState;
    ctx.mock.method(React, "useState", (initial: unknown) => useState(initial === "en" ? locale : initial));
    const t = translate(locale);
    for (const [amount, available, soldOut] of [[0, false, true], [10, false, true], [15, false, false], [30, true, false]] as const) {
      const item = { ...offer, availableDailyUsd: amount, available };
      const detail = { ...provider("seller"), dailySupply: [item], shareSupply: [], clientSupply: [] };
      const children = createElement(ProviderDetailDialog, {
        providerId: detail.id, generation: null, detail, loading: false, error: "", onClose() {},
      });
      const html = renderToStaticMarkup(createElement(LocaleProvider, { children }));
      assert.equal(html.includes(t("providers.detail.left", { amount })), !soldOut);
      assert.equal(html.includes(t("providers.detail.soldOut")), soldOut);
    }
  });
}

test("retired seats are a separate last item for both snapshots and live offers", () => {
  const base = {
    ...provider("seller").inventory, activeShareCount: 1, availableShareSeats: 1, hasShareMarket: true,
    dailyShareCount: 2, dailyAvailableCount: 2, hasTokenMarket: true, tokenShareCount: 3, hasClientMarket: true, idleHostTotal: 1,
  };
  const items = [offer, { ...offer, available: false }];
  for (const inventory of [base, { ...base, seatsRetired: false }]) {
    assert.equal(availableShares(inventory), 3);
    assert.equal(availableShares(inventory, items), 2);
    const summary = providerSupplySummary(inventory, items, zh, (cn) => cn);
    assert.deepEqual(summary.map((row) => row.key), ["share", "token", "client"]);
    assert.equal(summary[0].label, "Share · 2 个可买");
  }
  const inventory = { ...base, seatsRetired: true };
  assert.equal(availableShares(inventory), 2);
  assert.equal(availableShares(inventory, items), 1);
  const summary = providerSupplySummary(inventory, items, zh, (cn) => cn);
  assert.deepEqual(summary.map((row) => row.key), ["share", "token", "client", "seats"]);
  assert.equal(summary[0].label, "Share · 1 个可买");
  assert.equal(summary.at(-1)?.label, "旧车位 · 1 个空闲");
  assert.equal(providerSupplySummary(inventory, undefined, en, (_, us) => us).at(-1)?.label, "Old seats · 1 free");
  assert.equal(providerSupplySummary({ ...inventory, availableShareSeats: 0 }, items, zh, (cn) => cn).length, 3);
});

test("only old seats remain visible in All without qualifying for Share or an exploration badge", () => {
  const base = { ...provider("base").inventory, activeShareCount: 1, availableShareSeats: 1, hasShareMarket: true };
  const seller = (changes: Partial<typeof base> & { seatsRetired?: boolean }) =>
    provider("seller", { exploration: true, inventory: { ...base, ...changes } });
  for (const old of [seller({}), seller({ seatsRetired: false })]) {
    assert.equal(showExploration(old), true);
    assert.deepEqual(filterMarketProviders([old], { market: "share", availableOnly: true }), [old]);
  }
  const seats = seller({ seatsRetired: true });
  assert.deepEqual(providerSupplySummary(seats.inventory, [], zh, (cn) => cn).map((row) => row.key), ["seats"]);
  assert.deepEqual(filterMarketProviders([seats], {}), [seats]);
  assert.deepEqual(filterMarketProviders([seats], { market: "share" }), []);
  assert.equal(hasAvailableSupply(seats), false);
  assert.equal(showExploration(seats), false);
  const soldOut = seller({ seatsRetired: true, dailyShareCount: 1, hasTokenMarket: true, tokenShareCount: 2, tokenReadyCount: 0 });
  assert.equal(showExploration(soldOut), false);
  assert.deepEqual(filterMarketProviders([soldOut], { market: "share" }), [soldOut]);
  assert.deepEqual(filterMarketProviders([soldOut], { market: "share", availableOnly: true }), []);
  assert.equal(showExploration(seats, [offer]), true);
  const daily = seller({ seatsRetired: true, dailyShareCount: 1, dailyAvailableCount: 1 });
  assert.equal(showExploration(daily), true);
  assert.equal(showExploration(daily, []), false);
  assert.equal(showExploration(seller({ seatsRetired: true, hasTokenMarket: true, tokenShareCount: 1 })), true);
  assert.equal(showExploration(seller({ seatsRetired: true, hasClientMarket: true, idleHostTotal: 1 })), true);
});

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

const words: Words = (zh) => zh;
const astra = "gpt-6.3-astra";
const opus = "claude-opus-5-6";
const modelFamilies = { [astra]: "openai", [opus]: "anthropic", "gemini-3.1-pro": "google", "grok-4": "xai", "vendor/o3": "openai" };
function fixed(id: string, model: string, extra: Partial<MarketProviderDailySupply> = {}): MarketProviderDailySupply {
  return { ...offer, id, models: [model], fixedModel: model, source: { custom: true, name: "OpenAI", verification: null }, ...extra };
}

test("offer refreshes and returning to a tab use the last success for at most ten minutes", () => {
  const minute = 60_000;
  const receivedAt = 1234;
  assert.equal(canReuseProviderOffers(undefined, receivedAt), false);
  assert.equal(canReuseProviderOffers(receivedAt, receivedAt + minute), true);
  assert.equal(canReuseProviderOffers(receivedAt, receivedAt + 10 * minute), true);
  assert.equal(canReuseProviderOffers(receivedAt, receivedAt + 10 * minute + 1), false);
  const resumedAt = receivedAt + 30 * minute;
  assert.equal(canReuseProviderOffers(receivedAt, resumedAt), false);
  assert.equal(canReuseProviderOffers(resumedAt, resumedAt + minute), true);
  assert.equal(zh("providers.offers.stale", { time: "09:30" }), "挂售没更新成功，显示的是 09:30 的");
  assert.match(en("providers.offers.stale", { time: "9:30 AM" }), /9:30 AM/);
});

test("search uses model IDs, shop display names and family aliases, never a custom source's claims", () => {
  const relay = { ...fixed("c", opus), providerType: "openai", subscriptionLevel: "ChatGPT Pro" };
  const offers = { offers: { north: [relay, fixed("a", astra), fixed("g", "gemini-3.1-pro"), fixed("x", "grok-4")] }, modelFamilies };
  const hits = (query: string) => providerResults([provider("north")], { offers, query })[0]?.matches.map((item) => item.id) ?? [];
  for (const query of ["gpt", "ChatGPT", "CODEX", "openai", astra, "GPT-6.3 ASTRA"]) {
    assert.deepEqual(hits(query), ["a"]);
  }
  for (const query of ["anthropic", "claude", "OPUS 5.6", "claude-opus-5-6", "  north   Opus "]) {
    assert.deepEqual(hits(query), ["c"]);
  }
  for (const query of ["google", "Gemini"]) assert.deepEqual(hits(query), ["g"]);
  for (const query of ["xai", "GROK"]) assert.deepEqual(hits(query), ["x"]);
  assert.deepEqual(hits("openai opus"), []);
  assert.deepEqual(hits("opus astra"), []);
  assert.equal(dailySupplyTitle(relay, words), "自定义来源 · Claude Opus 5.6");
  const custom = [fixed("o", "vendor/o3"), { ...relay, models: [], fixedModel: null }];
  const selected = providerResults([provider("north")], { query: "codex", offers: { offers: { north: custom }, modelFamilies } });
  assert.deepEqual(selected[0].matches, [custom[0]]);
});

test("custom Share names match only the full name or the exact part before the client suffix", () => {
  const share = fixed("custom", astra, { shareName: "Grok-Heavy--Laptop" });
  const search = (query: string, item = share) => providerResults([provider("north")], {
    query, offers: { offers: { north: [item] }, modelFamilies },
  })[0]?.matches ?? [];
  for (const query of ["grok-heavy", " GROK-Heavy--laptop ", "GPT"]) assert.deepEqual(search(query), [share]);
  for (const query of ["grok", "heavy", "grok-he", "Laptop", "north grok-heavy"]) assert.deepEqual(search(query), []);
  const plain = { ...share, shareName: "Night-Pro" };
  assert.deepEqual(search("night-pro", plain), [plain]);
  assert.deepEqual(search("night", plain), []);
  for (const alias of ["gpt", "chatgpt", "openai", "codex", "claude", "anthropic", "gemini", "google", "grok", "xai"]) {
    const unnamed = { ...share, fixedModel: null, models: [], shareName: alias.toUpperCase() };
    assert.deepEqual(search(alias, unnamed), []);
    assert.deepEqual(search(alias, { ...unnamed, shareName: `${alias}--Laptop` }), []);
  }
});

test("model families and offer groups only read own properties, even for built-in names", () => {
  const rows = [fixed("c", "constructor"), fixed("p", "__proto__")];
  const sellers = [provider("north"), provider("constructor", { displayName: "east" }), provider("__proto__", { displayName: "west" })];
  const offers = { offers: { north: rows }, modelFamilies: {} };
  for (const row of rows) {
    assert.deepEqual(providerResults(sellers, { offers, query: row.models[0] })[0].matches, [row]);
  }
  for (const query of ["native", "object"]) assert.deepEqual(providerResults(sellers, { offers, query }), []);
  const own = { offers: { ["__proto__"]: rows }, modelFamilies: { constructor: "openai" } };
  assert.deepEqual(providerResults(sellers, { offers: own, query: "codex" })[0].matches, [rows[0]]);
});

test("official offers with no model list match by product, plan and Share, a supplier name alone stays collapsed", () => {
  const official = {
    ...offer, shareName: "Daylight", subscriptionLevel: "max_20x",
    providerIdentity: { schemaVersion: 1, category: "anthropic", displayName: "Anthropic", catalogVersion: "1" },
  };
  const offers = { offers: { north: [official] }, modelFamilies };
  const search = (query: string) => providerResults([provider("north", { displayName: "North Lake" })], { offers, query });
  for (const query of ["CLAUDE", "anthropic", "Max 20x", "max_20x", "DayLight", "dayl", "LAKE daylight max"]) {
    assert.deepEqual(search(query)[0].matches, [official]);
  }
  assert.equal(search("lake north").length, 1);
  assert.deepEqual(search("lake north")[0].matches, []);
  assert.deepEqual(search("")[0].matches, []);
  assert.deepEqual(search("north missing"), []);
  assert.equal(zh("providers.offers.upstream"), "跟随上游，买后可查");
});

test("Token and Client ignore daily offers, and a missing offers page leaves name search in rank order", () => {
  const inventory = { ...provider("base").inventory, hasShareMarket: true, hasTokenMarket: true, hasClientMarket: true };
  const sellers = ["first", "second"].map((id) => provider(id, { inventory }));
  const offers = { offers: { second: [fixed("a", astra)] }, modelFamilies };
  for (const market of ["client", "token"] as const) {
    assert.deepEqual(filterMarketProviders(sellers, { offers, market, query: "gpt" }), []);
    assert.deepEqual(filterMarketProviders(sellers, { offers, market, sort: "price" }), sellers);
  }
  assert.deepEqual(filterMarketProviders(sellers, { offers, market: "share", query: "gpt" }), [sellers[1]]);
  assert.deepEqual(filterMarketProviders(sellers, { offers: null, sort: "uptime" }), sellers);
  assert.deepEqual(filterMarketProviders(sellers, { offers: null, query: "SEC" }), [sellers[1]]);
});

const client: MarketProviderClientOffer = {
  countryCode: "DE", cyclePriceMinor: 900, freeDays: null, trialHours: 1, needsApproval: true, idleHosts: 1, totalHosts: 1,
};

test("Client summaries and offer rows need no client-market messages, even for unknown countries", () => {
  assert.ok(!routeMessageRegions("/providers").includes("client-market"));
  const t = (key: MessageKey, values?: MessageValues) => {
    assert.notEqual(regionForMessageKey(key), "client-market", key);
    return zh(key, values);
  };
  const inventory = { ...provider("p").inventory, hasClientMarket: true };
  const free = { ...client, countryCode: "—", cyclePriceMinor: 0, trialHours: 0 };
  for (const offers of [[free], [client], [client, { ...client, cyclePriceMinor: 2000 }]]) {
    providerSupplySummary(inventory, undefined, t, words, offers);
  }
  for (const offer of [client, free, { ...free, freeDays: 7 }]) {
    clientOfferText(offer, "zh-CN", t);
  }
});

test("Client summaries price only idle machines and only flag approval at the best price", () => {
  const inventory = { ...provider("p").inventory, hasClientMarket: true, idleHostTotal: 8 };
  const open = { ...client, countryCode: "JP", needsApproval: false };
  const dear = { ...open, cyclePriceMinor: 2000 };
  const free = { ...open, cyclePriceMinor: 0, freeDays: 7, trialHours: 0 };
  const busy = { ...free, idleHosts: 0 };
  const check = (clients: MarketProviderClientOffer[], cn: string, us: string) => {
    assert.equal(providerSupplySummary(inventory, undefined, zh, words, clients)[0].label, cn);
    assert.equal(providerSupplySummary(inventory, undefined, en, (_, text) => text, clients)[0].label, us);
  };
  check([busy], "Client · 0 台可用", "Client · 0 available");
  check([free, dear], "Client · 2 台可用 · 免费", "Client · 2 available · Free");
  check([{ ...free, needsApproval: true }], "Client · 1 台可用 · 免费 · 新租客需批准", "Client · 1 available · Free · New tenants need approval");
  check([busy, client, { ...dear, idleHosts: 0 }], "Client · 1 台可用 · $9.00/月 · 新租客需批准", "Client · 1 available · $9.00/month · New tenants need approval");
  check([client, open], "Client · 2 台可用 · $9.00/月", "Client · 2 available · $9.00/month");
  check([dear, client], "Client · 2 台可用 · $9.00/月起 · 新租客需批准", "Client · 2 available · from $9.00/month · New tenants need approval");
  check([open, dear, client], "Client · 3 台可用 · $9.00/月起", "Client · 3 available · from $9.00/month");
});

test("only an absent clients field falls back to snapshot counts for summaries and availableOnly", () => {
  const inventory = { ...provider("p").inventory, hasClientMarket: true, idleHostTotal: 4 };
  const seller = provider("north", { inventory });
  for (const market of ["all", "client"] as const) {
    for (const [clients, count] of [
      [undefined, 4], [{}, 0], [{ south: [client] }, 0], [{ north: [] }, 0],
      [{ north: [{ ...client, idleHosts: 0 }] }, 0], [{ north: [{ ...client, idleHosts: 2, totalHosts: 3 }] }, 2],
    ] as [MarketProviderOffers["clients"], number][]) {
      const filters = { market, offers: { offers: {}, modelFamilies: {}, clients } };
      const [result] = providerResults([seller], filters);
      const summary = providerSupplySummary(inventory, undefined, zh, words, result.clients);
      assert.equal(summary[0].available, count);
      if (!clients) assert.equal(summary[0].label, "Client · 4 台可用");
      assert.deepEqual(filterMarketProviders([seller], { ...filters, availableOnly: true }), count ? [seller] : []);
    }
    const fresh = provider("new");
    const offers = { offers: {}, modelFamilies: {}, clients: { new: [client] } };
    assert.deepEqual(filterMarketProviders([fresh], { market, offers, availableOnly: true }), [fresh]);
  }
});

test("Client price sort keeps tied suppliers in rank order, with no Share previews or model search", () => {
  const inventory = { ...provider("p").inventory, hasClientMarket: true, hasShareMarket: true };
  const sellers = ["busy", "paid", "missing", "free", "tied"].map((id) => provider(id, { inventory }));
  const free = { ...client, cyclePriceMinor: 0, trialHours: 0 };
  const busy = { ...free, idleHosts: 0 };
  const offers = {
    offers: { busy: [fixed("a", astra, { rateMilli: 50, uptimeMilli: 700 })], paid: [fixed("b", astra, { uptimeMilli: 950 })] },
    modelFamilies,
    clients: { busy: [busy], paid: [{ ...client, cyclePriceMinor: 2000 }, busy, client], free: [free], tied: [client] },
  };
  const rows = providerResults(sellers, { offers, market: "client", sort: "price" });
  assert.deepEqual(rows.map((row) => row.provider.id), ["free", "paid", "tied", "busy", "missing"]);
  assert.deepEqual(rows.map((row) => row.value), [0, 900, 900, Infinity, Infinity]);
  assert.ok(rows.every((row) => !row.items.length && !row.matches.length && !row.summaryItems.length));
  assert.deepEqual(filterMarketProviders(sellers, { offers, market: "client", query: "gpt" }), []);
  assert.deepEqual(filterMarketProviders(sellers, { offers, market: "client", query: "PAID" }), [sellers[1]]);
  const params = new URLSearchParams("market=client&sort=uptime");
  const sort = providerSort(params.get("sort"));
  assert.equal(providerSort(sort, "client"), "rank");
  assert.deepEqual(filterMarketProviders(sellers, { offers, market: "client", sort }), sellers);
  assert.equal(providerSort(params.get("sort"), "share"), "uptime");
  assert.equal(filterMarketProviders(sellers, { offers, market: "share", sort })[0].id, "paid");
  assert.deepEqual(filterMarketProviders(sellers, { offers, market: "all", sort: "price" }), sellers);
  assert.equal(providerResults(sellers, { offers, market: "share" })[0].clients, undefined);
  assert.deepEqual([zh("providers.sort.rank"), zh("providers.sort.price")], ["排名", "价格低"]);
  assert.deepEqual([en("providers.sort.rank"), en("providers.sort.price")], ["Rank", "Lowest price"]);
});

test("Client detail terms use the shop's dollars, days and trial hours in both languages", () => {
  assert.deepEqual(clientOfferText(client, "zh-CN", zh), {
    country: "DE", name: "德国", price: "$9.00/月", trial: "免费试用 1 小时", approval: "新租客需批准", hosts: "1/1 台可用",
  });
  assert.deepEqual(clientOfferText(client, "en", en), {
    country: "DE", name: "Germany", price: "$9.00/month", trial: "Free trial · 1 hour", approval: "New tenants need approval", hosts: "1/1 available",
  });
  const free = { ...client, countryCode: "—", cyclePriceMinor: 0, trialHours: 0, needsApproval: false };
  assert.equal(clientOfferText(free, "zh-CN", zh).price, "免费");
  assert.equal(clientOfferText(free, "en", en).price, "Free");
  assert.deepEqual(clientOfferText({ ...free, freeDays: 7 }, "zh-CN", zh), {
    country: undefined, name: "国家未知", price: "免费 7 天", trial: null, approval: null, hosts: "1/1 台可用",
  });
  assert.deepEqual(clientOfferText({ ...free, freeDays: 7 }, "en", en), {
    country: undefined, name: "Unknown country", price: "Free for 7 days", trial: null, approval: null, hosts: "1/1 available",
  });
  assert.equal(clientOfferText({ ...free, freeDays: 1 }, "en", en).price, "Free for 1 day");
  assert.equal(clientOfferText({ ...client, trialHours: 2 }, "en", en).trial, "Free trial · 2 hours");
  assert.equal(zh("providers.client.unavailable"), "暂不可租");
  assert.equal(en("providers.client.unavailable"), "Not available");
});

test("Client detail links only idle groups and keeps the old country chips without clientOffers", () => {
  const render = (clientOffers?: MarketProviderClientOffer[]) => renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(ProviderClientSupply, {
      detail: { id: "mp_north", clientOffers, clientSupply: [{ countryCode: "US", idleHosts: 1, totalHosts: 2 }] },
    }),
  }));
  const legacy = render();
  assert.match(legacy, /country-flag/);
  assert.match(legacy, /United States · 1 \/ 2 idle/);
  assert.doesNotMatch(legacy, /<a |New tenants|month/);
  const html = render([client, { ...client, countryCode: "—" }, { ...client, countryCode: "JP", idleHosts: 0 }]);
  assert.equal(html.match(/<a /g)?.length, 2);
  assert.match(html, /href="\/client-market\/?\?provider=mp_north&amp;country=DE"/);
  assert.match(html, /href="\/client-market\/?\?provider=mp_north"/);
  assert.match(html, /Germany.*\$9\.00\/month.*Free trial · 1 hour.*New tenants need approval.*1\/1 available/);
  assert.match(html, /Unknown country.*grayscale.*Japan.*0\/1 available.*Not available/);
  assert.doesNotMatch(html, /—|United States|country=JP/);
});

test("summaries group by the displayed model or plan, keep shop prices, skip unavailable offers and stop at four", () => {
  const cheap = fixed("cheap", astra, { rateMilli: 75 });
  const priced = [fixed("down", astra, { rateMilli: 10, steady: false }), fixed("burn", astra, { rateMilli: 25, burnMilli: 1200 }),
    fixed("normal", astra), cheap];
  const summary = dailySupplySummary([
    fixed("sold", opus, { available: false }), ...priced,
    { ...offer, subscriptionLevel: "Claude Max" }, fixed("x", "grok-4"), fixed("g", "gemini-3.1-pro"), fixed("o", "vendor/o3"),
  ], words);
  assert.deepEqual(summary.entries.map(({ name }) => name), ["GPT-6.3 Astra", "Claude Max", "grok-4", "Gemini 3.1 Pro"]);
  assert.equal(summary.entries[0].item, cheap);
  assert.equal(summary.more, 1);
  const high = fixed("high", astra, { rateMilli: 20, burnMilli: 2000 });
  assert.equal(dailySupplySummary([high, priced[1]], words).entries[0].item.id, "burn");
  assert.deepEqual(dailySupplySummary([{ ...cheap, available: false }], words), { entries: [], more: 0 });
});

test("unfixed offers show the first model and the total, with the custom prefix only in titles", () => {
  const english: Words = (_, en) => en;
  const single = { ...offer, subscriptionLevel: "Pro", models: [astra] };
  const many = { ...single, models: [astra, opus] };
  const custom = { ...many, source: fixed("c", astra).source };
  const unknown = { ...custom, id: "unknown", models: [], rateMilli: 1, uptimeMilli: 1000 };
  const label = (item: MarketProviderDailySupply, w = words) => dailySupplySummary([item], w).entries[0].name;
  assert.equal(dailySupplyTitle(single, words), "GPT-6.3 Astra");
  assert.equal(label(single), "GPT-6.3 Astra");
  assert.equal(dailySupplyTitle(many, words), "GPT-6.3 Astra 等 2 个模型");
  assert.equal(label(many), "GPT-6.3 Astra 等 2 个模型");
  assert.equal(dailySupplyTitle(custom, words), "自定义来源 · GPT-6.3 Astra 等 2 个模型");
  assert.equal(label(custom), "GPT-6.3 Astra 等 2 个模型");
  assert.equal(dailySupplyTitle(custom, english), "Custom source · 2 models including GPT-6.3 Astra");
  assert.equal(label(custom, english), "2 models including GPT-6.3 Astra");
  assert.equal(dailySupplyTitle(unknown, words), "自定义来源");
  assert.equal(label(unknown, english), "Custom source");
  for (const sort of ["rank", "price", "uptime"] as const) {
    const summary = dailySupplySummary([unknown, single], words, sort);
    assert.deepEqual(summary.entries.map(({ name }) => name), ["GPT-6.3 Astra", "自定义来源"]);
  }
});

test("summary prices separate whole and daily offers, then put risky offers after reliable prices", () => {
  const daily = fixed("daily", astra, { rateMilli: 80 });
  const whole = fixed("whole", astra, { whole: true, rateMilli: 50 });
  const items = [
    fixed("burn", opus, { rateMilli: 10, burnMilli: 2000 }),
    fixed("down", "grok-4", { rateMilli: 15, steady: false }),
    daily, fixed("expensive", astra, { whole: true }), whole,
  ];
  for (const sort of ["rank", "price"] as const) {
    const summary = dailySupplySummary(items, words, sort);
    assert.deepEqual(summary.entries.map(({ item }) => item.id), ["whole", "daily", "down", "burn"]);
    assert.deepEqual(summary.entries.slice(0, 2).map(({ name }) => name), ["GPT-6.3 Astra", "GPT-6.3 Astra"]);
  }
});

test("the offer that sets the sort value stays in the four visible groups, even without a model", () => {
  const named = [astra, opus, "grok-4", "gemini-3.1-pro"].map((id) => fixed(id, id, { uptimeMilli: 990 }));
  const unknown = { ...named[0], id: "unknown", fixedModel: null, models: [], rateMilli: 10, uptimeMilli: 999 };
  for (const sort of ["price", "uptime"] as const) {
    const summary = dailySupplySummary([unknown, ...named], words, sort);
    assert.deepEqual(summary.entries.map(({ item }) => item.id), [astra, opus, "grok-4", "unknown"]);
    assert.equal(summary.more, 1);
  }
});

test("price uses the shop's lowest eligible discount including whole Shares, uptime uses the best known value, ties retain rank", () => {
  const sellers = ["a", "b", "c", "d", "e"].map((id, i) => provider(id, { rankPosition: i + 1 }));
  const offers: MarketProviderOffers = {
    offers: {
      a: [fixed("sold", astra, { rateMilli: 1, uptimeMilli: 1000, available: false }), fixed("other", opus, { rateMilli: 2, uptimeMilli: 999 })],
      b: [fixed("whole", astra, { whole: true, monthlyUnits: "1", uptimeMilli: 800 })],
      c: [fixed("burn", astra, { rateMilli: 60, burnMilli: 2000, uptimeMilli: 960 }), fixed("offline", astra, { available: false, uptimeMilli: 999 })],
      d: [fixed("no-sample", astra, { rateMilli: 80 }), fixed("burn-low", astra, { rateMilli: 10, burnMilli: 1500 })],
      e: [fixed("one", astra, { rateMilli: 200, uptimeMilli: 900 }), fixed("two", astra, { uptimeMilli: 960 }),
        fixed("down-low", astra, { rateMilli: 20, steady: false, uptimeMilli: 700 })],
    },
    modelFamilies,
  };
  const sorted = (sort: "price" | "rank" | "uptime", query = "GPT") =>
    filterMarketProviders(sellers, { query, offers, sort }).map((p) => p.rankPosition);
  assert.deepEqual(sorted("rank"), [1, 2, 3, 4, 5]);
  assert.deepEqual(sorted("price"), [4, 2, 5, 3, 1]);
  assert.deepEqual(providerResults(sellers, { offers, query: "GPT", sort: "price" }).map(({ value }) => value),
    [80_000, 100_000, 100_000, 120_000, Infinity]);
  assert.deepEqual(sorted("uptime"), [3, 5, 2, 1, 4]);
  assert.deepEqual(sorted("price", ""), [1, 4, 2, 5, 3]);
  const matches = providerResults([sellers[2]], { query: "gpt", offers })[0].matches;
  assert.deepEqual(matches.map((item) => item.id), ["burn", "offline"]);
  assert.equal(dailySupplyHref(matches[1]), null);
});

test("a low interrupted price cannot outrank the summary price, and previews keep three buyable offers", () => {
  const fourth = fixed("fourth", astra, { steady: false, rateMilli: 20, burnMilli: 1500 });
  const offers = {
    offers: {
      first: [fixed("regular", astra)],
      second: [
        fixed("sold", astra, { available: false }),
        fixed("unrelated", opus, { rateMilli: 1 }),
        ...[1, 2, 3].map((n) => fixed(String(n), astra, { rateMilli: 110 + n })),
        fourth,
      ],
    },
    modelFamilies,
  };
  const [first, second] = providerResults([provider("first"), provider("second")], { offers, query: "astra", sort: "price" });
  assert.equal(first.provider.id, "first");
  assert.equal(second.value, 111_000);
  assert.equal(dailySupplySummary(second.summaryItems, words, "price").entries[0].item.id, "1");
  assert.deepEqual(second.matches.map((item) => item.id), ["1", "2", "3"]);
  assert.equal(second.more, 2);
  const only = { offers: { second: [fourth] }, modelFamilies };
  assert.equal(providerResults([provider("second")], { offers: only, sort: "price" })[0].value, 30_000);
});

test("uptime orders buyable previews and summaries by the best sample in each group", () => {
  const rows = [
    fixed("no-sample", astra),
    fixed("sold", astra, { uptimeMilli: 1000, available: false }),
    fixed("cheap", astra, { rateMilli: 50, uptimeMilli: 970 }),
    fixed("other", "vendor/o3", { uptimeMilli: 980 }),
    fixed("best", astra, { rateMilli: 200, uptimeMilli: 991 }),
    fixed("unrelated", opus, { uptimeMilli: 999 }),
  ];
  const offers = { offers: { north: rows }, modelFamilies };
  const [result] = providerResults([provider("north")], { offers, query: "gpt", sort: "uptime" });
  assert.equal(result.value, -991);
  assert.deepEqual(result.matches.map((item) => item.id), ["best", "other", "cheap"]);
  assert.equal(result.more, 2);
  const summary = dailySupplySummary(result.summaryItems, words, "uptime");
  assert.deepEqual(summary.entries.map(({ item }) => item.id), ["best", "other"]);
  assert.equal(dailySupplySummary(result.summaryItems, words, "price").entries[0].item.id, "cheap");
  const value = percent(summary.entries[0].item.uptimeMilli!);
  assert.equal(zh("providers.offers.uptime", { value }), "近 7 天 99.1%");
  assert.equal(en("providers.offers.uptime", { value }), "7-day uptime 99.1%");
});

test("sort links round-trip independently from the market and open supplier, rank is implicit", () => {
  const params = new URLSearchParams("provider=mp_public&market=share");
  for (const sort of ["price", "uptime", "rank"] as const) {
    writeProviderSort(params, sort);
    assert.equal(providerSort(new URLSearchParams(params.toString()).get("sort")), sort);
    assert.equal(params.get("provider"), "mp_public");
    assert.equal(params.get("market"), "share");
  }
  assert.equal(params.has("sort"), false);
  assert.equal(providerSort("unexpected"), "rank");
});

test("30-day prices agree with the first shop choice, including a remainder and a whole Share", () => {
  for (const [left, min, whole, monthlyUnits] of [
    [30, 15, false, "388800000"], [25, 15, false, "648000000"], [10, 10, true, "259200000"],
  ] as const) {
    const item = { ...offer, whole, totalDailyUsd: left, availableDailyUsd: left, minDailyUsd: min, monthlyUnits };
    const target = marketTarget(new URL(dailySupplyHref(item)!, "https://example.com").searchParams);
    assert.equal(target.whole, whole);
    assert.equal(target.dailyUsd, choices(item)[0]);
    assert.equal(cost(target.dailyUsd!, item.rateMilli).toString(), monthlyUnits);
    const label = zh(whole ? "providers.offers.wholePrice" : "providers.offers.startPrice", { price: money(monthlyUnits) });
    assert.equal(label, whole ? "整租 · 30 天 $30.00" : left === 25 ? "30 天 $75.00 起" : "30 天 $45.00 起");
  }
});
