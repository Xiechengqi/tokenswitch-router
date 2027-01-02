import { ApiError } from "@/lib/api";
import { buildDashboardHref, DASHBOARD_SHARE_MARKET_PATH } from "@/lib/dashboard-nav";
import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import { formatUsdMoney } from "@/lib/market-money";
import { regionName, SHOP_UNKNOWN_COUNTRY, shopCountryKey } from "./client-market/host-utils";
import { actualRate, cheapest, choices, family, familyKeyName, MAJOR_FAMILIES, percent, planName, type Words } from "@/components/market/daily/model";
import { modelName } from "@/components/market/token/model-groups";
import { offerParams } from "@/components/market/daily/route";
import { PROVIDER_CATEGORY_ORDER, providerCategory } from "@/lib/provider-presentation";
import type {
  MarketProvider,
  MarketProviderClientOffer,
  MarketProviderDailySupply,
  MarketProviderDetail,
  MarketProviderOffers,
  MarketProviderRankGeneration,
  MyMarketProvider,
  ShareProviderCategory,
} from "@/lib/types";

export const PROVIDER_MARKET_FILTERS = ["all", "share", "token", "client"] as const;
export type ProviderMarketFilter = (typeof PROVIDER_MARKET_FILTERS)[number];

/** The market filter from `?market=`; anything else shows every market. */
export function providerMarketFilter(value: string | null | undefined): ProviderMarketFilter {
  return PROVIDER_MARKET_FILTERS.includes(value as ProviderMarketFilter) ? value as ProviderMarketFilter : "all";
}

export type ProviderSort = "rank" | "price" | "uptime";

export function providerSort(value: string | null, market: ProviderMarketFilter = "all"): ProviderSort {
  if (market === "token" || (market === "client" && value === "uptime")) return "rank";
  return value === "price" || value === "uptime" ? value : "rank";
}

export function writeProviderSort(params: URLSearchParams, sort: ProviderSort) {
  if (sort === "rank") params.delete("sort");
  else params.set("sort", sort);
}

export function showsDailyOffers(market: ProviderMarketFilter) {
  return market === "all" || market === "share";
}

export const PROVIDER_OFFERS_MAX_AGE_MS = 10 * 60_000;

export function canReuseProviderOffers(receivedAt: number | undefined, now: number) {
  return receivedAt != null && now - receivedAt <= PROVIDER_OFFERS_MAX_AGE_MS;
}

export function actorBoundValue<T>(
  snapshot: { actorKey: string; value: T } | null,
  actorKey: string,
) {
  return snapshot?.actorKey === actorKey ? snapshot.value : null;
}

function hasShareListings(inventory: MarketProvider["inventory"], items?: MarketProviderDailySupply[]) {
  return !!items?.length || (inventory.seatsRetired ? inventory.dailyShareCount > 0 : inventory.hasShareMarket);
}

export function availableShares(inventory: MarketProvider["inventory"], items?: MarketProviderDailySupply[]) {
  const daily = items ? items.filter((item) => item.available).length : inventory.dailyAvailableCount ?? 0;
  return daily + (inventory.seatsRetired ? 0 : inventory.availableShareSeats);
}

function availableTokens(inventory: MarketProvider["inventory"]) {
  return inventory.tokenReadyCount ?? inventory.tokenShareCount;
}

export function tokenSupplySummary(inventory: MarketProvider["inventory"], t: Translate) {
  const available = availableTokens(inventory);
  const label = t(inventory.tokenReadyCount == null ? "providers.supply.token" : "providers.supply.tokenReady", { count: available });
  return { key: "token", available, label };
}

export function tokenSupplyDetail(inventory: MarketProvider["inventory"], t: Translate) {
  const { tokenShareCount: count, tokenReadyCount: ready } = inventory;
  if (ready == null) return t("providers.detail.tokenSupply", { count });
  return t(count === 1 ? "providers.detail.tokenSupplyReadyOne" : "providers.detail.tokenSupplyReady", { count, ready });
}

function idleClients(inventory: MarketProvider["inventory"], clients?: MarketProviderClientOffer[]) {
  return clients?.reduce((sum, item) => sum + item.idleHosts, 0) ?? inventory.idleHostTotal;
}

function cheapestClient(clients: MarketProviderClientOffer[]) {
  let best: MarketProviderClientOffer | undefined;
  for (const item of clients) {
    if (!item.idleHosts) continue;
    if (!best || item.cyclePriceMinor < best.cyclePriceMinor
      || (item.cyclePriceMinor === best.cyclePriceMinor && !item.needsApproval)) best = item;
  }
  return best;
}

function clientPrice(price: number, t: Translate, from = false) {
  if (price === 0) return t("providers.client.free");
  return t(from ? "providers.client.fromMonthly" : "providers.client.monthly", {
    price: formatUsdMoney(price, "en-US"),
  });
}

function clientSummary(count: number, t: Translate, clients?: MarketProviderClientOffer[]) {
  const label = t("providers.supply.clientAvailable", { count });
  const best = clients && cheapestClient(clients);
  if (!best) return label;
  const from = clients.some((item) => item.idleHosts > 0 && item.cyclePriceMinor !== best.cyclePriceMinor);
  return [label, clientPrice(best.cyclePriceMinor, t, from), best.needsApproval && t("providers.client.approval")]
    .filter(Boolean).join(" · ");
}

export function clientOfferText(item: MarketProviderClientOffer, locale: AppLocale, t: Translate) {
  const country = shopCountryKey(item.countryCode);
  const duration = (unit: "day" | "hour", count: number) =>
    new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "long" })
      .formatToParts(count).filter((part) => part.type !== "literal").map((part) => part.value).join(" ");
  return {
    country: country === SHOP_UNKNOWN_COUNTRY ? undefined : country,
    name: country === SHOP_UNKNOWN_COUNTRY ? t("providers.client.unknownCountry") : regionName(country, locale, t),
    price: !item.cyclePriceMinor && item.freeDays
      ? t("providers.client.freeDays", { duration: duration("day", item.freeDays) })
      : clientPrice(item.cyclePriceMinor, t),
    trial: item.trialHours ? t("lease.trial", { duration: duration("hour", item.trialHours) }) : null,
    approval: item.needsApproval ? t("providers.client.approval") : null,
    hosts: t("providers.client.hosts", { idle: item.idleHosts, total: item.totalHosts }),
  };
}

export function providerSupplySummary(
  inventory: MarketProvider["inventory"], items: MarketProviderDailySupply[] | undefined, t: Translate, w: Words,
  clients?: MarketProviderClientOffer[],
) {
  const shares = availableShares(inventory, items);
  const { availableShareSeats: free } = inventory;
  const idle = idleClients(inventory, clients);
  return [
    hasShareListings(inventory, items) && (items !== undefined || shares > 0)
      ? { key: "share", available: shares, label: t("providers.supply.shareAvailable", { count: shares }) }
      : null,
    inventory.hasTokenMarket ? tokenSupplySummary(inventory, t) : null,
    inventory.hasClientMarket || clients?.length
      ? { key: "client", available: idle, label: clientSummary(idle, t, clients) }
      : null,
    inventory.seatsRetired && free > 0
      ? { key: "seats", available: free, label: w(`旧车位 · ${free} 个空闲`, `Old seats · ${free} free`) }
      : null,
  ].filter((item) => item !== null);
}

export function hasAvailableSupply(
  { inventory }: MarketProvider, market: ProviderMarketFilter = "all", items?: MarketProviderDailySupply[],
  clients?: MarketProviderClientOffer[],
) {
  const share = inventory.seatsRetired
    ? availableShares(inventory, items) > 0
    : inventory.hasShareMarket && availableShares(inventory) > 0;
  const token = inventory.hasTokenMarket && availableTokens(inventory) > 0;
  const client = (inventory.hasClientMarket || !!clients?.length) && idleClients(inventory, clients) > 0;
  return { share, token, client, all: share || token || client }[market];
}

export function showExploration(provider: MarketProvider, items?: MarketProviderDailySupply[]) {
  const { inventory } = provider;
  const oldSeats = inventory.seatsRetired && (inventory.activeShareCount > 0 || inventory.availableShareSeats > 0);
  return provider.exploration && provider.status !== "paused" && (!oldSeats || hasAvailableSupply(provider, "all", items));
}

function byUptime(a: MarketProviderDailySupply, b: MarketProviderDailySupply) {
  return (b.uptimeMilli ?? -1) - (a.uptimeMilli ?? -1);
}

function bestOffer(available: MarketProviderDailySupply[], sort: ProviderSort) {
  if (sort !== "uptime") return cheapest(available)[0];
  return available.reduce((best, item) => byUptime(item, best) < 0 ? item : best);
}

export function sortedDailySupply(items: MarketProviderDailySupply[], sort: ProviderSort = "rank") {
  return [...items].sort((a, b) =>
    Number(b.available) - Number(a.available)
    || (a.available && sort === "uptime" ? byUptime(a, b) : 0)
    || (a.available ? Number(a.steady === false) - Number(b.steady === false) : 0)
    || actualRate(a) - actualRate(b));
}

/** Quota left but not `available`: the Share is offline or has all its buyers. */
export function dailySupplySoldOut(item: MarketProviderDailySupply) {
  return item.availableDailyUsd < item.minDailyUsd;
}

export function dailySupplyHref(item: MarketProviderDailySupply) {
  if (!item.available) return null;
  return buildDashboardHref(DASHBOARD_SHARE_MARKET_PATH, offerParams(item, choices(item)[0] ?? item.minDailyUsd));
}

function branded(item: MarketProviderDailySupply) {
  return { ...item, providerType: item.providerIdentity?.displayName || "Share" };
}

function supplyModelName(item: MarketProviderDailySupply, w: Words) {
  if (item.fixedModel) return modelName(item.fixedModel);
  if (!item.models?.length) return null;
  const first = modelName(item.models[0]);
  const count = item.models.length;
  return count === 1 ? first : w(`${first} 等 ${count} 个模型`, `${count} models including ${first}`);
}

export function dailySupplyTitle(item: MarketProviderDailySupply, w: Words) {
  const plan = planName(branded(item), w);
  const name = supplyModelName(item, w);
  if (!name) return plan;
  if (item.fixedModel) return item.source?.custom ? plan : `${name} · ${plan}`;
  return item.source?.custom ? `${plan} · ${name}` : name;
}

export function dailySupplySummary(items: MarketProviderDailySupply[], w: Words, sort: ProviderSort = "rank") {
  const groups = new Map<string, { name: string; rows: MarketProviderDailySupply[] }>();
  for (const item of items) {
    if (!item.available) continue;
    const name = supplyModelName(item, w) ?? planName(branded(item), w);
    const key = `${item.whole}:${name}`;
    const group = groups.get(key);
    if (group) group.rows.push(item);
    else groups.set(key, { name, rows: [item] });
  }
  const entries = Array.from(groups.values(), ({ name, rows }) => ({
    name,
    item: bestOffer(rows, sort),
  }));
  const unnamed = (item: MarketProviderDailySupply) => item.source?.custom === true && !item.fixedModel && !item.models?.length;
  const reliable = (item: MarketProviderDailySupply) => item.steady && item.burnMilli == null;
  entries.sort(({ item: a }, { item: b }) =>
    Number(unnamed(a)) - Number(unnamed(b))
    || (sort === "uptime" ? byUptime(a, b) : 0)
    || Number(reliable(b)) - Number(reliable(a))
    || actualRate(a) - actualRate(b));

  const visible = entries.slice(0, 4);
  // Even an unnamed group or a fallback price can determine the supplier's position.
  if (sort !== "rank" && entries.length > visible.length) {
    const candidates = entries.map(({ item }) => item);
    const index = candidates.indexOf(bestOffer(candidates, sort));
    if (index >= visible.length) visible[visible.length - 1] = entries[index];
  }
  return { entries: visible, more: entries.length - visible.length };
}

function aliases(key: string) {
  return [key, familyKeyName(key), ...(key === "openai" ? ["gpt", "codex"] : [])];
}

const typeAliases = new Set(MAJOR_FAMILIES.flatMap(aliases).map((name) => name.toLowerCase()));

function matchesCustomShareName(item: MarketProviderDailySupply, query: string) {
  if (!item.source?.custom || typeAliases.has(query)) return false;
  const name = item.shareName.trim().toLowerCase();
  return query === name || query === name.split("--", 1)[0];
}

function offerText(item: MarketProviderDailySupply, families: MarketProviderOffers["modelFamilies"]) {
  const fields = item.models.flatMap((id) => {
    const key = Object.hasOwn(families, id) ? families[id] : undefined;
    return [id, modelName(id), ...(key ? aliases(key) : [])];
  });
  if (!item.source?.custom) {
    const plan = branded(item);
    fields.push(
      item.shareName, item.subscriptionLevel ?? "", planName(plan, (zh) => zh),
      item.providerIdentity?.displayName ?? "", ...aliases(family(plan)),
    );
  }
  return fields.join(" ").toLowerCase();
}

type ProviderFilters = {
  query?: string;
  market?: ProviderMarketFilter;
  availableOnly?: boolean;
  /** The name the page shows, when it differs from `displayName`. */
  nameOf?: (provider: MarketProvider) => string;
  offers?: MarketProviderOffers | null;
  sort?: ProviderSort;
};

function sortValue(items: MarketProviderDailySupply[], sort: ProviderSort) {
  if (sort === "rank") return 0;
  const available = items.filter((item) => item.available);
  if (!available.length) return Infinity;
  const best = bestOffer(available, sort);
  if (sort === "uptime") return best.uptimeMilli == null ? Infinity : -best.uptimeMilli;
  return actualRate(best);
}

/** Each term must match the supplier or the same offer. A name alone opens no rows. */
export function providerResults(providers: MarketProvider[], filters: ProviderFilters) {
  const { market = "all", query = "", nameOf, availableOnly } = filters;
  const search = query.trim().toLowerCase();
  const terms = search.split(/\s+/).filter(Boolean);
  const page = showsDailyOffers(market) ? filters.offers : null;
  const clientOffers = market === "all" || market === "client" ? filters.offers?.clients : undefined;
  const sort = page || clientOffers ? providerSort(filters.sort ?? null, market) : "rank";
  const results = providers.flatMap((provider) => {
    const items = page && Object.hasOwn(page.offers, provider.id) ? page.offers[provider.id] : [];
    // Missing field means an older Router or a failed read. A missing seller means zero listings.
    const clients = clientOffers && (Object.hasOwn(clientOffers, provider.id) ? clientOffers[provider.id] : []);
    if (market === "share" && !hasShareListings(provider.inventory, items)) return [];
    if (market === "token" && !provider.inventory.hasTokenMarket) return [];
    if (market === "client" && !provider.inventory.hasClientMarket && !clients?.length) return [];
    if (availableOnly && !hasAvailableSupply(provider, market, page ? items : undefined, clients)) return [];

    const name = [provider.displayName, nameOf?.(provider)].join(" ").toLowerCase();
    const remaining = terms.filter((term) => !name.includes(term));
    const required = remaining.length ? remaining : terms;
    const matches = page && terms.length ? items.filter((item) => {
      if (matchesCustomShareName(item, search)) return true;
      const text = offerText(item, page.modelFamilies);
      return required.every((term) => text.includes(term));
    }) : [];
    if (remaining.length && !matches.length) return [];
    const compared = terms.length ? matches : items;
    return [{
      provider, items, clients,
      value: market === "client" && sort === "price"
        ? cheapestClient(clients ?? [])?.cyclePriceMinor ?? Infinity
        : sortValue(compared, sort),
      summaryItems: sort === "rank" ? items : compared,
      matches: sortedDailySupply(matches, sort).slice(0, 3),
      more: Math.max(0, matches.length - 3),
    }];
  });
  // The input is the published display order, including exploration slots.
  return sort === "rank" ? results : results.sort((a, b) => a.value - b.value);
}

export function filterMarketProviders(providers: MarketProvider[], filters: ProviderFilters) {
  return providerResults(providers, filters).map(({ provider }) => provider);
}

export type RankProgress = {
  buyers: { count: number; min: number; met: boolean };
  days: { count: number; min: number; met: boolean };
};

/** How far a collecting Provider is from the formal-rank thresholds. */
export function rankProgress(
  provider: Pick<MarketProvider, "independentBuyerCount" | "observationDays">,
  generation: Pick<MarketProviderRankGeneration, "minimumIndependentBuyers" | "minimumObservationDays">,
): RankProgress {
  return {
    buyers: {
      count: provider.independentBuyerCount,
      min: generation.minimumIndependentBuyers,
      met: provider.independentBuyerCount >= generation.minimumIndependentBuyers,
    },
    days: {
      count: provider.observationDays,
      min: generation.minimumObservationDays,
      met: provider.observationDays >= generation.minimumObservationDays,
    },
  };
}

export type ProviderLoadError = "notReady" | "notFound" | "generic";

/** Coded Router errors become page states instead of raw server text. */
export function providerLoadError(reason: unknown): ProviderLoadError {
  if (!(reason instanceof ApiError)) return "generic";
  if (reason.code === "provider_rank_not_ready" || reason.status === 503) return "notReady";
  if (reason.code === "provider_not_found" || reason.status === 404) return "notFound";
  return "generic";
}

export function basisPointsScore(value?: number) {
  if (value == null || !Number.isFinite(value)) return undefined;
  return Math.max(0, Math.min(10_000, value)) / 100;
}

export function formatBasisPointScore(value: number | undefined, locale: string) {
  const score = basisPointsScore(value);
  if (score == null) return "—";
  const formatted = new Intl.NumberFormat(locale, {
    maximumFractionDigits: 1,
    minimumFractionDigits: score > 0 && score < 10 ? 1 : 0,
  }).format(score);
  return `${formatted} / 100`;
}

function paidUptime(service: number, down: number) {
  return percent((service - down) * 1000 / service);
}

/** The server reports zero paid time for older rankings and small samples. */
export function providerUptime({ shareServiceSeconds, shareDownSeconds }: MarketProvider["quality"]) {
  return shareServiceSeconds ? paidUptime(shareServiceSeconds, shareDownSeconds) : null;
}

export function rowQuality(provider: MarketProvider, locale: string) {
  const uptime = providerUptime(provider.quality);
  if (uptime) return { label: "providers.uptime", value: uptime } as const;
  if (!isFormallyRanked(provider)) return null;
  return { label: "providers.component.serviceQuality", value: formatBasisPointScore(provider.components.serviceQualityBps, locale) } as const;
}

type Translate = (key: MessageKey, values?: MessageValues) => string;

export function buyerCountText(
  { independentBuyerCount: count, quality: { paidBuyerCount: paid } }: Pick<MarketProvider, "independentBuyerCount" | "quality">,
  t: Translate,
  context: "row" | "detail" = "row",
) {
  const buyers = context === "detail" ? String(count) : t(count === 1 ? "providers.buyers.one" : "providers.buyers.many", { count });
  if (paid == null || count === 0) return buyers;
  if (count === 1) return t(paid ? "providers.buyers.paid" : "providers.buyers.notPaid", { buyers });
  if (paid === 0) return t("providers.buyers.nonePaid", { buyers });
  if (paid === count) return t("providers.buyers.allPaid", { buyers });
  return t("providers.buyers.somePaid", { buyers, paid });
}

export function clientReclaimText(
  counts: MarketProvider["quality"]["clientReclaims"],
  t: Translate,
  section: "providers" | "providerStanding" = "providers",
) {
  return counts ? t(`${section}.clientReclaims`, counts) : null;
}

export function providerClientRecord({ inventory, clientRecord }: Pick<MarketProviderDetail, "inventory" | "clientRecord">) {
  return inventory.hasClientMarket ? clientRecord : undefined;
}

export function downtimeHours(seconds: number, t: Translate) {
  if (seconds < 3600) return t("providerStanding.lessThanHour");
  const count = Math.round(seconds / 3600);
  return t(count === 1 ? "providerStanding.hour" : "providerStanding.hours", { count });
}

export function standingDowntime({ standing, downtime }: Pick<MyMarketProvider, "standing" | "downtime">, t: Translate) {
  const quality = standing?.quality;
  if (!quality?.shareServiceSeconds) return null;
  const { shareServiceSeconds: service, shareDownSeconds: down } = quality;
  if ((service - down) / service >= 0.995) return null;
  return {
    summary: t("providerStanding.downtime", { duration: downtimeHours(down, t), uptime: paidUptime(service, down) }),
    shares: (downtime ?? []).map(({ shareName, downSeconds, serviceSeconds }) =>
      t("providerStanding.downtimeShare", {
        name: shareName, duration: downtimeHours(downSeconds, t), uptime: paidUptime(serviceSeconds, downSeconds),
      })),
  };
}

/** A formal rank is only safe to show when all public rank fields agree. */
export function isFormallyRanked(
  provider: Pick<MarketProvider, "rankState" | "rankPosition" | "scoreBps">,
) {
  return provider.rankState === "ranked"
    && Number.isInteger(provider.rankPosition)
    && (provider.rankPosition ?? 0) > 0
    && provider.scoreBps != null
    && Number.isFinite(provider.scoreBps)
    && provider.scoreBps >= 0
    && provider.scoreBps <= 10_000;
}

export type ShareSupplyGroup = {
  category: ShareProviderCategory;
  shares: number;
  availableSeats: number;
};

/** A Provider's Shares counted per model provider, in the catalog's order. */
export function shareSupplyGroups(supply: MarketProviderDetail["shareSupply"]): ShareSupplyGroup[] {
  const groups = new Map<ShareProviderCategory, ShareSupplyGroup>();
  for (const row of supply) {
    const category = providerCategory(row.providerIdentity);
    const group = groups.get(category) ?? { category, shares: 0, availableSeats: 0 };
    group.shares += 1;
    group.availableSeats += row.availableSeats;
    groups.set(category, group);
  }
  return PROVIDER_CATEGORY_ORDER.flatMap((category) => groups.get(category) ?? []);
}
