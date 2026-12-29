"use client";

import type { MessageKey } from "@/lib/i18n-catalogs/keys";

export const LOCALE_STORAGE_KEY = "tokenswitch_router_locale_v1";
export const SUPPORTED_LOCALES = ["en", "zh-CN"] as const;
export type AppLocale = (typeof SUPPORTED_LOCALES)[number];
export type { MessageKey };
export type MessageValues = Record<string, string | number>;
type Messages = Partial<Record<MessageKey, string>>;
export type MessageRegion = Region;
type Region = "core" | "market" | "share-market" | "client-market" | "vouchers" | "clients" | "account" | "settings" | "operations" | "metrics" | "gateway" | "providers" | "other";

const prefixRegion: Record<string, Region> = {
  common:"core",moneyError:"core",nav:"core",home:"core",auth:"core",accounts:"core",announcement:"core",feedback:"core",stats:"core",progress:"core",
  maintenance:"market",market:"market",catalog:"market",availability:"market",marketAccess:"market",marketApproval:"market",marketCheckout:"market",marketTrial:"market",marketWallet:"market",marketNotifications:"market",walletQuick:"market",lease:"market",
  shareMarket:"share-market",shareCheckout:"share-market",shareRent:"share-market",shareSeatTerms:"share-market",shareRentalAudit:"share-market",shareTermination:"share-market",rental:"share-market",rentalAudit:"share-market",
  clientMarket:"client-market",clientCheckout:"client-market",clientTermination:"client-market",clientRentals:"client-market",clientTrial:"client-market",online:"client-market",workspace:"client-market",
  walletVoucher:"vouchers",billing:"vouchers",
  dashboard:"clients",clientShares:"clients",lifecycle:"clients",onboard:"clients",chat:"clients",clientLogs:"clients",map:"clients",quota:"clients",
  account:"account",notificationCenter:"account",
  settings:"settings",marketProviderFinance:"settings",walletPolicy:"settings",commission:"settings",walletAccess:"settings",marketFinanceOverview:"settings",walletSecurity:"settings",walletTransfer:"settings",walletPage:"settings",walletError:"settings",balanceErrand:"settings",financialConfirm:"settings",earningConversion:"settings",earningSettlement:"settings",
  operations:"operations",moderation:"operations",shareModeration:"operations",accountModeration:"operations",notifications:"operations",logs:"operations",version:"operations",
  metrics:"metrics",gateway:"gateway",modelHub:"gateway",agentClients:"gateway",federation:"gateway",
  providers:"providers",providerStanding:"providers",providerCenter:"providers",
};

const loaders: Record<Region, Record<AppLocale, () => Promise<{ default: Messages }>>> = {
  core:{en:async()=>({default:(await import("./i18n-catalogs/en/core")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/core")).default})},
  market:{en:async()=>({default:(await import("./i18n-catalogs/en/market")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/market")).default})},
  "share-market":{en:async()=>({default:(await import("./i18n-catalogs/en/share-market")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/share-market")).default})},
  "client-market":{en:async()=>({default:(await import("./i18n-catalogs/en/client-market")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/client-market")).default})},
  vouchers:{en:async()=>({default:(await import("./i18n-catalogs/en/vouchers")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/vouchers")).default})},
  clients:{en:async()=>({default:(await import("./i18n-catalogs/en/clients")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/clients")).default})},
  account:{en:async()=>({default:(await import("./i18n-catalogs/en/account")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/account")).default})},
  settings:{en:async()=>({default:(await import("./i18n-catalogs/en/settings")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/settings")).default})},
  operations:{en:async()=>({default:(await import("./i18n-catalogs/en/operations")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/operations")).default})},
  metrics:{en:async()=>({default:(await import("./i18n-catalogs/en/metrics")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/metrics")).default})},
  gateway:{en:async()=>({default:(await import("./i18n-catalogs/en/gateway")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/gateway")).default})},
  providers:{en:async()=>({default:(await import("./i18n-catalogs/en/providers")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/providers")).default})},
  other:{en:async()=>({default:(await import("./i18n-catalogs/en/other")).default}),"zh-CN":async()=>({default:(await import("./i18n-catalogs/zh-CN/other")).default})},
};

const catalogs: Record<AppLocale, Messages> = { en: {}, "zh-CN": {} };
const otherLocale = (locale: AppLocale): AppLocale => (locale === "en" ? "zh-CN" : "en");
function compatibilityCatalog(locale: AppLocale) {
  return new Proxy(catalogs[locale], {
    get(target, property, receiver) {
      const value = Reflect.get(target, property, receiver);
      if (value !== undefined || typeof property !== "string" || !property.includes(".")) return value;
      requestMessage(locale, property as MessageKey);
      // Callers format this text at once, so it is never undefined while loading.
      return catalogs[otherLocale(locale)][property as MessageKey] ?? "";
    },
    // Both languages hold the same keys, and only the one in use is loaded.
    has(target, property) {
      if (property in target || property in catalogs[otherLocale(locale)]) return true;
      if (typeof property === "string" && property.includes(".")) requestMessage(activeLocale(), property as MessageKey);
      return false;
    },
  });
}
/** Compatibility view for non-rendering helpers. Reads also request their
 * region, so a lazily opened surface can fill in after its catalog arrives. */
export const messages = {
  en: compatibilityCatalog("en"),
  "zh-CN": compatibilityCatalog("zh-CN"),
} as Record<AppLocale, Record<MessageKey, string>>;
const loaded = new Set<string>();
/** Regions some text was read from before they arrived. Only their arrival
 * has to redraw the page, so a region loaded ahead of use costs no render. */
const missed = new Set<string>();
const pending = new Map<string, Promise<void>>();
const listeners = new Set<() => void>();
let version = 0;

function publish() {
  version += 1;
  listeners.forEach((listener) => listener());
}
export function i18nCatalogVersion() { return version; }
export function subscribeI18nCatalogs(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Text of the top bar and other parts of every page. It lives in `core`, so
 * opening a market never pulls in the console's catalogs. */
const CORE_KEYS = ["walletError.FINANCIAL_", "walletError.MARKET_FINANCE_HOLD", "walletError.WALLET_INCOMING_LIMIT", "account.nav.", "chat.open", "chat.unread", "federation.self", "federation.official", "federation.community", "dashboard.pageOnline", "dashboard.emailSent24h"];
export function regionForMessageKey(key: MessageKey): Region {
  return CORE_KEYS.some((core) => key.startsWith(core)) ? "core" : prefixRegion[key.split(".")[0]] || "other";
}
function activeLocale(): AppLocale { return readStoredLocale() || detectBrowserLocale(); }
/** Tests register every catalog at once instead of waiting for imports. */
export function registerMessages(locale: AppLocale, values: Messages) {
  Object.assign(catalogs[locale], values);
}
export function loadMessageRegion(locale: AppLocale, region: Region) {
  // Static export: every page must render the same without its catalogs.
  if (typeof window === "undefined") return Promise.resolve();
  const id = `${locale}:${region}`;
  if (loaded.has(id)) return Promise.resolve();
  const current = pending.get(id);
  if (current) return current;
  const next = loaders[region][locale]().then(({ default: values }) => {
    Object.assign(catalogs[locale], values);
    loaded.add(id);
    pending.delete(id);
    if (missed.delete(id)) publish();
  }).catch((error) => {
    pending.delete(id);
    throw error;
  });
  pending.set(id, next);
  return next;
}
export function loadMessageRegions(locale: AppLocale, regions: readonly Region[]) {
  return Promise.allSettled(regions.map((region) => loadMessageRegion(locale, region)));
}
export function routeMessageRegions(pathname: string): readonly Region[] {
  if (pathname.startsWith("/share-market")) return ["core", "market", "share-market"];
  if (pathname.startsWith("/token-market")) return ["core", "market"];
  if (pathname.startsWith("/client-market")) return ["core", "market", "client-market"];
  if (pathname.startsWith("/vouchers")) return ["core", "market", "vouchers"];
  if (pathname.startsWith("/settings")) return ["core", "settings"];
  if (pathname.startsWith("/operations")) return ["core", "operations"];
  if (pathname.startsWith("/metrics")) return ["core", "metrics"];
  if (pathname.startsWith("/gateway")) return ["core", "gateway"];
  if (pathname.startsWith("/providers")) return ["core", "market", "providers", "share-market"];
  if (pathname.startsWith("/account")) return ["core", "account"];
  if (pathname.startsWith("/clients") || pathname === "/") return ["core", "clients"];
  return ["core"];
}
/** Regions in the language in use. Missing text never blocks the caller. */
export function loadCurrentRegions(regions: readonly Region[]) {
  return loadMessageRegions(activeLocale(), regions);
}
/** The same regions the page already uses, for a language switch without gaps. */
export function loadUsedRegions(locale: AppLocale) {
  const regions = new Set([...loaded, ...pending.keys()].map((id) => id.slice(id.indexOf(":") + 1) as Region));
  return loadMessageRegions(locale, [...regions]);
}
export function messageCatalog(locale: AppLocale) { return catalogs[locale]; }
export function requestMessage(locale: AppLocale, key: MessageKey) {
  const region = regionForMessageKey(key);
  const id = `${locale}:${region}`;
  if (loaded.has(id) || typeof window === "undefined") return;
  missed.add(id);
  void loadMessageRegion(locale, region).catch(() => undefined);
}

export function normalizeLocale(value: string | null | undefined): AppLocale | null {
  if (!value) return null;
  if (value === "zh-CN" || value.toLowerCase().startsWith("zh")) return "zh-CN";
  if (value === "en" || value.toLowerCase().startsWith("en")) return "en";
  return null;
}
export function detectBrowserLocale(): AppLocale {
  if (typeof navigator === "undefined") return "en";
  const languages = navigator.languages?.length ? navigator.languages : [navigator.language];
  return languages.some((language) => normalizeLocale(language) === "zh-CN") ? "zh-CN" : "en";
}
export function readStoredLocale(): AppLocale | null {
  if (typeof localStorage === "undefined") return null;
  return normalizeLocale(localStorage.getItem(LOCALE_STORAGE_KEY));
}
export function writeStoredLocale(locale: AppLocale) {
  if (typeof localStorage === "undefined") return;
  localStorage.setItem(LOCALE_STORAGE_KEY, locale);
}
export function interpolate(template: string, values?: MessageValues) {
  if (!values) return template;
  return template.replace(/\{(\w+)\}/g, (match, key) => String(values[key] ?? match));
}
