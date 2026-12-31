import { ApiError } from "@/lib/api";
import { buildDashboardHref, DASHBOARD_SHARE_MARKET_PATH } from "@/lib/dashboard-nav";
import type { MessageKey, MessageValues } from "@/lib/i18n";
import { actualRate, percent } from "@/components/market/daily/model";
import { offerParams } from "@/components/market/daily/route";
import { PROVIDER_CATEGORY_ORDER, providerCategory } from "@/lib/provider-presentation";
import type {
  MarketProvider,
  MarketProviderDailySupply,
  MarketProviderDetail,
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

export function actorBoundValue<T>(
  snapshot: { actorKey: string; value: T } | null,
  actorKey: string,
) {
  return snapshot?.actorKey === actorKey ? snapshot.value : null;
}

export function availableShares(inventory: MarketProvider["inventory"]) {
  return inventory.availableShareSeats + (inventory.dailyAvailableCount ?? 0);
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

export function hasAvailableSupply({ inventory }: MarketProvider, market: ProviderMarketFilter = "all") {
  const share = inventory.hasShareMarket && availableShares(inventory) > 0;
  const token = inventory.hasTokenMarket && availableTokens(inventory) > 0;
  const client = inventory.hasClientMarket && inventory.idleHostTotal > 0;
  return { share, token, client, all: share || token || client }[market];
}

export function sortedDailySupply(items: MarketProviderDailySupply[]) {
  return [...items].sort((a, b) =>
    Number(b.available) - Number(a.available)
    || (a.available ? Number(a.steady === false) - Number(b.steady === false) : 0)
    || actualRate(a) - actualRate(b));
}

/** Quota left but not `available`: the Share is offline or has all its buyers. */
export function dailySupplySoldOut(item: MarketProviderDailySupply) {
  return item.availableDailyUsd < item.minDailyUsd;
}

export function dailySupplyHref(item: MarketProviderDailySupply) {
  if (!item.available) return null;
  const { availableDailyUsd: left, minDailyUsd: min } = item;
  const amount = left > min && left - min < min ? left : min;
  return buildDashboardHref(DASHBOARD_SHARE_MARKET_PATH, offerParams(item, amount));
}

export function filterMarketProviders(
  providers: MarketProvider[],
  filters: {
    query?: string;
    market?: ProviderMarketFilter;
    availableOnly?: boolean;
    /** The name the page shows, when it differs from `displayName`. */
    nameOf?: (provider: MarketProvider) => string;
  },
) {
  const query = (filters.query || "").trim().toLocaleLowerCase();
  const market = filters.market || "all";
  return providers.filter((provider) => {
    if (query) {
      const names = [provider.displayName, filters.nameOf?.(provider) ?? ""];
      if (!names.some((name) => name.toLocaleLowerCase().includes(query))) return false;
    }
    if (market === "share" && !provider.inventory.hasShareMarket) return false;
    if (market === "token" && !provider.inventory.hasTokenMarket) return false;
    if (market === "client" && !provider.inventory.hasClientMarket) return false;
    if (filters.availableOnly && !hasAvailableSupply(provider, market)) return false;
    return true;
  });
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
