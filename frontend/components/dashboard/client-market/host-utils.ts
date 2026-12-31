import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import type { ClientAiReach } from "@/lib/client-ai-reach";
import { validLeaseChange, type ClientLeaseChange } from "@/lib/client-lease-change";
import type { ListingAvailability, OnlineListing, OnlineSellerItem } from "@/lib/online-client-market";
import type { DashboardClient } from "@/lib/types";

export const CLIENT_MARKET_POLL_MS = 20_000;

export const ROUTER_OPEN_LOGIN_EVENT = "router-open-login";

export type UpdateCatalogSearch = (update: (params: URLSearchParams) => void) => void;

/** A successful sign-in replaces the whole market view. Write the existing
 * checkout link before that happens, never while the dialog is still pending. */
export function requestRentalLogin(id: string, updateSearch: UpdateCatalogSearch) {
  const controller = new AbortController();
  const { signal } = controller;
  window.addEventListener("router-login-dialog-changed", event => {
    if ((event as CustomEvent).detail?.open === false) controller.abort();
  }, { signal });
  window.addEventListener("router-auth-changed", event => {
    if (!(event as CustomEvent).detail?.accessToken) return;
    controller.abort();
    updateSearch(params => {
      params.set("scope", "all");
      params.set("focus", id);
      params.set("rent", "1");
    });
  }, { signal, capture: true });
  window.dispatchEvent(new Event(ROUTER_OPEN_LOGIN_EVENT));
  return controller;
}

export function clearRentalQuery(params: URLSearchParams) {
  params.delete("rent");
  params.delete("focus");
}

export function filterReachableClients(params: URLSearchParams, service: keyof ClientAiReach) {
  clearRentalQuery(params);
  params.set("scope", "all");
  params.set(service, "1");
}

export type ClientMarketWorkspace = "catalog" | "selling" | "manage";

/** Only "manage" requires a session capability. It holds the audit, which once was a tab of its own. */
export function clientMarketWorkspaceFromQuery(view: string | null, tab: string | null): ClientMarketWorkspace {
  if (view === "audit") return "manage";
  if (view === "selling" || view === "manage") return view;
  if (!view && tab === "mine") return "selling";
  return "catalog";
}

export function clientMarketTenantFromQuery(view: string | null, rentalId: string | null): boolean {
  return view === "rentals" || Boolean(rentalId?.trim());
}

export const SHOP_CONTINENTS = [
  "all",
  "asia",
  "europe",
  "north_america",
  "south_america",
  "oceania",
  "africa",
  "other",
] as const;

export type ShopContinent = (typeof SHOP_CONTINENTS)[number];

export const SHOP_UNKNOWN_COUNTRY = "unknown";

const SHOP_CONTINENT_MEMBERS: Record<Exclude<ShopContinent, "all" | "other">, readonly string[]> = {
  africa: ["DZ", "AO", "BJ", "BW", "BF", "BI", "CV", "CM", "CF", "TD", "KM", "CG", "CD", "CI", "DJ", "EG", "GQ", "ER", "SZ", "ET", "GA", "GM", "GH", "GN", "GW", "KE", "LS", "LR", "LY", "MG", "MW", "ML", "MR", "MU", "MA", "MZ", "NA", "NE", "NG", "RW", "ST", "SN", "SC", "SL", "SO", "ZA", "SS", "SD", "TZ", "TG", "TN", "UG", "ZM", "ZW", "EH", "RE", "YT", "SH"],
  asia: ["AF", "AM", "AZ", "BH", "BD", "BT", "BN", "KH", "CN", "CY", "GE", "HK", "IN", "ID", "IR", "IQ", "IL", "JP", "JO", "KZ", "KW", "KG", "LA", "LB", "MO", "MY", "MV", "MN", "MM", "NP", "KP", "OM", "PK", "PS", "PH", "QA", "SA", "SG", "KR", "LK", "SY", "TW", "TJ", "TH", "TL", "TR", "TM", "AE", "UZ", "VN", "YE", "IO"],
  europe: ["AX", "AL", "AD", "AT", "BY", "BE", "BA", "BG", "HR", "CZ", "DK", "EE", "FO", "FI", "FR", "DE", "GI", "GR", "GG", "VA", "HU", "IS", "IE", "IM", "IT", "JE", "LV", "LI", "LT", "LU", "MT", "MD", "MC", "ME", "NL", "MK", "NO", "PL", "PT", "RO", "RU", "SM", "RS", "SK", "SI", "ES", "SJ", "SE", "CH", "UA", "GB", "XK"],
  north_america: ["AI", "AG", "AW", "BS", "BB", "BZ", "BM", "BQ", "VG", "CA", "KY", "CR", "CU", "CW", "DM", "DO", "SV", "GL", "GD", "GP", "GT", "HT", "HN", "JM", "MQ", "MX", "MS", "NI", "PA", "PR", "BL", "KN", "LC", "MF", "PM", "VC", "SX", "TT", "TC", "US", "VI"],
  south_america: ["AR", "BO", "BR", "CL", "CO", "EC", "FK", "GF", "GY", "PY", "PE", "SR", "UY", "VE"],
  oceania: ["AS", "AU", "CX", "CC", "CK", "FJ", "PF", "GU", "HM", "KI", "MH", "FM", "NR", "NC", "NZ", "NU", "NF", "MP", "PW", "PG", "PN", "WS", "SB", "TK", "TO", "TV", "VU", "WF"],
};

const SHOP_COUNTRY_CONTINENT = new Map<string, Exclude<ShopContinent, "all" | "other">>(
  (Object.entries(SHOP_CONTINENT_MEMBERS) as Array<[Exclude<ShopContinent, "all" | "other">, readonly string[]]>)
    .flatMap(([continent, codes]) => codes.map((code) => [code, continent] as const)),
);

export function shopContinentForCountry(code: string | null | undefined): Exclude<ShopContinent, "all"> {
  const normalized = (code || "").trim().toUpperCase();
  if (!/^[A-Z]{2}$/.test(normalized) || normalized === SHOP_UNKNOWN_COUNTRY) return "other";
  return SHOP_COUNTRY_CONTINENT.get(normalized) || "other";
}

export type ShopCountryCard = {
  code: string;
  continent: Exclude<ShopContinent, "all">;
  idle: number;
  total: number;
};

export type OnlineShopListing = {
  country: string | null;
  state: string;
  occupied: boolean;
  healthy: boolean;
  availability?: ListingAvailability;
  owned?: boolean;
  exclusiveManagement?: boolean;
  ownerRental?: boolean;
  buyerAction?: OnlineListing["buyerAction"];
  buyerBlockReason?: OnlineListing["buyerBlockReason"];
};

export function onlineShopSpecLine(hardware?: { arch?: string; cpu?: number | null; memoryBytes?: number | null } | null) {
  const memory = hardware?.memoryBytes;
  return [
    hardware?.arch,
    hardware?.cpu != null ? `${hardware.cpu}C` : "",
    memory != null ? `${new Intl.NumberFormat("en", { maximumFractionDigits: 1 }).format(memory / 2 ** 30)}G` : "",
  ].filter(Boolean).join(" · ");
}

type ShopAvailabilityFields = Omit<OnlineShopListing, "country">;

export function preferredListingClient(clients: DashboardClient[]) {
  const unlisted = clients.filter((c) => !c.installation.marketListed);
  const free = unlisted.filter((c) => !c.installation.shareBuyers);
  const choices = free.length ? free : unlisted;
  return choices.find((c) => c.installation.marketLeaseV1 && c.clientTunnel?.online) ?? choices[0] ?? clients[0];
}

const unavailableStates = [
  "offline", "occupied", "share_in_use", "paused", "upgrading", "switching", "upgrade_required",
  "unavailable", "locking", "unlocking", "unlisted",
] as const;

export function onlineListingAvailability(listing: ShopAvailabilityFields): ListingAvailability {
  if (listing.state !== "listed") return "unavailable";
  if (listing.availability !== undefined) {
    if (listing.availability !== "available") {
      return unavailableStates.find((state) => state === listing.availability) ?? "unavailable";
    }
  } else {
    // Older Router responses lack an availability reason. A failed probe alone cannot identify an offline tunnel.
    if (listing.occupied) return "occupied";
    if (listing.exclusiveManagement !== true) return "upgrade_required";
    if (!listing.healthy) return "unavailable";
  }
  return listing.owned && listing.ownerRental !== true ? "upgrade_required" : "available";
}

export function onlineListingRentable(listing: ShopAvailabilityFields) {
  return onlineListingAvailability(listing) === "available";
}

type BuyerAction = NonNullable<OnlineListing["buyerAction"]>;

export function onlineListingBuyerAction(listing: ShopAvailabilityFields, authenticated: boolean): BuyerAction {
  if (!onlineListingRentable(listing)) return "unavailable";
  if (!authenticated) return "login";
  return listing.buyerAction ?? (listing.owned ? "self_rent" : "rent");
}

export function onlineListingDirectlyRentable(listing: ShopAvailabilityFields) {
  const action = onlineListingBuyerAction(listing, true);
  return action === "rent" || action === "self_rent" || action === "login";
}

/** Available now, but the seller still has to approve this buyer first. */
export function onlineListingApprovable(listing: ShopAvailabilityFields) {
  return onlineListingBuyerAction(listing, true) === "request_access" && !listing.buyerBlockReason;
}

/** The buyer already applied and is waiting for the seller. It is not fresh stock. */
export function onlineListingApprovalPending(listing: ShopAvailabilityFields) {
  return onlineListingBuyerAction(listing, true) === "request_access" && listing.buyerBlockReason === "approval_pending";
}

/** In stock for the buyer: directly rentable or visible with an approval step. */
export function onlineListingInStock(listing: ShopAvailabilityFields) {
  return onlineListingDirectlyRentable(listing) || onlineListingApprovable(listing);
}

/** Shown by the default catalog filter. A pending application must not make the host vanish. */
export function onlineListingCatalogVisible(listing: ShopAvailabilityFields) {
  return onlineListingInStock(listing) || onlineListingApprovalPending(listing);
}

const marketStates = [
  "available", ...unavailableStates, "starting", "active", "ending", "cleaning", "released",
] as const;

export function onlineStatusKey(state: string) {
  const known = marketStates.find(value => value === state);
  if (known === "upgrade_required") return "clientMarket.shop.upgrade";
  if (known === "share_in_use") return "online.occupied";
  return known ? (`online.${known}` as const) : "online.unknown";
}

export function sellerStatusKey(
  state: string,
  { paused, hostSyncPending }: Pick<OnlineSellerItem, "paused" | "hostSyncPending"> = {},
) {
  if (state === "share_in_use") return "clientMarket.shop.shareInUse";
  if (hostSyncPending) return "online.hostSyncPending";
  return paused ? "online.paused" : onlineStatusKey(state);
}

export function aggregateOnlineShopCountries(listings: readonly OnlineShopListing[]): ShopCountryCard[] {
  const cards = new Map<string, ShopCountryCard>();
  for (const listing of listings) {
    const code = shopCountryKey(listing.country);
    const card = cards.get(code) || {
      code,
      continent: shopContinentForCountry(code === SHOP_UNKNOWN_COUNTRY ? "" : code),
      idle: 0,
      total: 0,
    };
    card.total += 1;
    if (onlineListingInStock(listing)) card.idle += 1;
    cards.set(code, card);
  }
  return Array.from(cards.values());
}

export function shopCountryKey(code: string | null | undefined) {
  const normalized = (code || "").trim().toUpperCase();
  return /^[A-Z]{2}$/.test(normalized) ? normalized : SHOP_UNKNOWN_COUNTRY;
}

export function sortShopCountries(
  cards: readonly ShopCountryCard[],
  nameOf: (code: string) => string,
) {
  return [...cards].sort((left, right) => right.idle - left.idle
    || nameOf(left.code).localeCompare(nameOf(right.code))
    || left.code.localeCompare(right.code));
}

export const SHOP_BROWSE_KEY = "tokenswitch_router_client_market_shop_browse_v1";
export const SHOP_SORTS = ["stability", "price", "age"] as const;
export type ShopSort = (typeof SHOP_SORTS)[number];

type ShopReliability = Partial<Pick<OnlineListing,
  "registeredAt" | "onlineRate30d" | "observedMinutes30d" | "observedDays30d" |
  "onlineRate24h" | "observedMinutes24h" | "observationCoverage24h"
>>;

type ShopSortable = ShopAvailabilityFields & ShopReliability & {
  installationId: string;
  cyclePriceMinor: number;
  rentalRecord?: { frequentReclaims: boolean };
};

function registeredTime(value?: string) {
  const time = value ? Date.parse(value) : Number.NaN;
  return Number.isFinite(time) ? time : Number.POSITIVE_INFINITY;
}

export function shopReliability(listing: ShopReliability, now = Date.now()) {
  const monthly = listing.onlineRate30d !== undefined;
  const observed = monthly ? listing.observedMinutes30d ?? 0 : listing.observedMinutes24h ?? 0;
  const rate = observed > 0 ? (monthly ? listing.onlineRate30d : listing.onlineRate24h) ?? null : null;
  const dayMs = 86_400_000;
  const firstDay = (Math.floor(now / dayMs) - 29) * dayMs;
  const registered = registeredTime(listing.registeredAt);
  const since = Number.isFinite(registered) ? Math.max(registered, firstDay) : firstDay;
  const possibleMinutes = Math.max(1, Math.floor((now - since) / 60_000));
  const sufficient = rate != null && (monthly
    ? (listing.observedDays30d ?? 0) >= 3 && observed * 2 >= possibleMinutes
    : (listing.observationCoverage24h ?? 0) >= 50);
  return { monthly, rate, sufficient };
}

export function sortShopListings<T extends ShopSortable>(listings: readonly T[], sort: ShopSort = "stability", now = Date.now()): T[] {
  return listings.map((listing) => ({
    listing,
    stock: onlineListingDirectlyRentable(listing) ? 3 : onlineListingApprovable(listing) ? 2 : onlineListingApprovalPending(listing) ? 1 : 0,
    health: shopReliability(listing, now),
    age: registeredTime(listing.registeredAt),
    price: listing.owned ? 0 : listing.cyclePriceMinor,
  })).sort((left, right) => {
    const stock = right.stock - left.stock;
    if (stock) return stock;
    const age = left.age - right.age;
    if (sort === "age" && age) return age;
    const price = left.price - right.price;
    if (sort === "price" && price) return price;
    const reclaims = Number(!!left.listing.rentalRecord?.frequentReclaims) - Number(!!right.listing.rentalRecord?.frequentReclaims);
    if (sort === "stability" && reclaims) return reclaims;
    const leftHealth = left.health;
    const rightHealth = right.health;
    const confidence = Number(rightHealth.sufficient) - Number(leftHealth.sufficient);
    const rate = leftHealth.sufficient && rightHealth.sufficient && leftHealth.monthly === rightHealth.monthly
      ? (rightHealth.rate ?? 0) - (leftHealth.rate ?? 0)
      : 0;
    return confidence || rate || age || left.listing.installationId.localeCompare(right.listing.installationId);
  }).map(({ listing }) => listing);
}

/** Case-insensitive match on the title, the public name, the seller and the country. */
export function matchesShopQuery(
  listing: { title?: string | null; label: string; sellerEmail?: string; country: string | null },
  query: string,
  countryName: (code: string) => string,
) {
  const needle = query.trim().toLowerCase();
  if (!needle) return true;
  const code = shopCountryKey(listing.country);
  return [listing.title, listing.label, listing.sellerEmail, code === SHOP_UNKNOWN_COUNTRY ? "" : code,
    code === SHOP_UNKNOWN_COUNTRY ? "" : countryName(code)]
    .some((part) => (part || "").toLowerCase().includes(needle));
}

export const SHOP_PAGE_SIZE = 24;

type Translate = (key: MessageKey, values?: MessageValues) => string;
const regions: Partial<Record<AppLocale, Intl.DisplayNames>> = {};

export function regionName(code: string | null | undefined, locale: AppLocale, t: Translate) {
  const normalized = (code || "").toUpperCase();
  if (!/^[A-Z]{2}$/.test(normalized)) return t("clientMarket.shop.unknownRegion");
  const names = regions[locale] ??= new Intl.DisplayNames([locale], { type: "region" });
  return names.of(normalized) || normalized;
}

/** List every cause, but describe the right to leave just once. */
export function leaseChangeText(
  change: ClientLeaseChange | null | undefined, locale: AppLocale, t: Translate,
  view: "buyer" | "seller" | "preview" | "record", outage = false,
) {
  if (!validLeaseChange(change)) return "";
  const { country, services } = change;
  const parts: string[] = [];
  const restore: string[] = [];
  const from = country ? regionName(country.from, locale, t) : "";
  if (country) {
    parts.push(t(view === "buyer" ? "clientMarket.change.country" : "clientMarket.change.moved", {
      from, to: regionName(country.to, locale, t),
    }));
    if (country.pending) {
      parts.push(t(outage || services.length ? "clientMarket.change.checking" :
        view === "seller" ? "clientMarket.change.sellerPending" : "clientMarket.change.pending", { from }));
    } else if (view === "seller") restore.push(t("clientMarket.change.restoreCountry", { from }));
  }
  if (services.length) {
    const names = { services: services.join(locale === "en" ? " and " : " 和 ") };
    parts.push(t("clientMarket.change.ai", names));
    if (view === "seller") restore.push(t("clientMarket.change.restoreAi", names));
  }
  if (outage) parts.push(t("clientMarket.change.outage"));
  if (restore.length) {
    parts.push(t("clientMarket.change.seller", { restore: restore.join(locale === "en" ? " and " : "并") }));
  } else if (outage || services.length || !country?.pending) {
    parts.push(t(view === "preview" ? "clientMarket.change.preview" :
      view === "record" ? "clientMarket.change.record" : "clientMarket.change.free"));
  }
  return parts.join(locale === "en" ? " " : "");
}

export function endReasonText(reason: string, change: ClientLeaseChange | null | undefined, locale: AppLocale, t: Translate) {
  return leaseChangeText(change, locale, t, "record", reason === "client_outage") || t(endReasonKey(reason));
}

/** Why a Client rental ended, including a seller reclaim and a completed trial. */
export function endReasonKey(reason: string | null | undefined): MessageKey {
  switch (reason) {
    case "voluntary":
      return "clientTermination.voluntary";
    case "provider_issue":
      return "clientTermination.providerIssue";
    case "platform_issue":
      return "clientTermination.platformIssue";
    case "client_outage":
      return "clientMarket.endReason.client_outage";
    case "client_price_increase":
    case "client_price_unconfirmed":
    case "client_country_changed":
    case "client_ai_blocked":
      return `clientMarket.endReason.${reason}`;
    case "idle":
    case "unused":
      return `clientMarket.endReason.${reason}`;
    case "provider_reclaim":
      return "clientMarket.endReason.provider_reclaim";
    case "trial_completed":
      return "clientMarket.endReason.trial_completed";
    case "workspace_expired":
      return "clientMarket.endReason.workspace_expired";
    case "client_unreachable":
      return "clientMarket.endReason.client_unreachable";
    case "insufficient_funds":
      return "clientMarket.endReason.insufficient_funds";
    default:
      return "clientTermination.systemExit";
  }
}
