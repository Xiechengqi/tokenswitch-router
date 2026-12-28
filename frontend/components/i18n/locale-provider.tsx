"use client";

import * as React from "react";
import { usePathname } from "next/navigation";
import { I18nProvider } from "react-aria-components";
import {
  detectBrowserLocale,
  i18nCatalogVersion,
  interpolate,
  loadMessageRegions,
  loadUsedRegions,
  messageCatalog,
  readStoredLocale,
  requestMessage,
  routeMessageRegions,
  subscribeI18nCatalogs,
  type AppLocale,
  type MessageKey,
  writeStoredLocale,
} from "@/lib/i18n";
import {
  DEFAULT_USD_CNY_RATE_MICROS,
  formatUsdCnyRate,
  readStoredDisplayCurrency,
  setMarketMoneyDisplay,
  writeStoredDisplayCurrency,
  type DisplayCurrency,
} from "@/lib/market-money";

type LocaleContextValue = {
  locale: AppLocale;
  setLocale: (locale: AppLocale) => void;
  displayCurrency: DisplayCurrency;
  setDisplayCurrency: (currency: DisplayCurrency) => void;
  fxRateFresh: boolean;
  fxRateMicros: number;
  fxRateLabel: string;
  /** The text of the opened page has arrived (or cannot). */
  messagesReady: boolean;
  t: (key: MessageKey, values?: Record<string, string | number>) => string;
};

const MARKET_REGIONS = ["core", "market", "share-market", "client-market", "vouchers"] as const;
const useBrowserLayoutEffect = typeof window === "undefined" ? React.useEffect : React.useLayoutEffect;

// Start with the module, ahead of hydration.
if (typeof window !== "undefined") {
  void loadMessageRegions(readStoredLocale() || detectBrowserLocale(), routeMessageRegions(window.location.pathname));
}

const LocaleContext = React.createContext<LocaleContextValue | null>(null);

export function LocaleProvider({ children }: { children: React.ReactNode }) {
  // Hydrate exactly the exported HTML, then apply the real language before the
  // browser paints. Pages wait for `messagesReady`, so no English shows first.
  const [locale, setLocaleState] = React.useState<AppLocale>("en");
  const [hydrated, setHydrated] = React.useState(false);
  const [messagesReady, setMessagesReady] = React.useState(false);
  const wantedLocale = React.useRef<AppLocale>("en");
  const [displayCurrency, setDisplayCurrencyState] = React.useState<DisplayCurrency>("USD");
  const [fxRateFresh, setFxRateFresh] = React.useState(false);
  const [fxRateMicros, setFxRateMicros] = React.useState(DEFAULT_USD_CNY_RATE_MICROS);
  const pathname = usePathname() || "/";
  const catalogVersion = React.useSyncExternalStore(subscribeI18nCatalogs, i18nCatalogVersion, () => 0);

  useBrowserLayoutEffect(() => {
    const next = readStoredLocale() || detectBrowserLocale();
    wantedLocale.current = next;
    setLocaleState(next);
    setHydrated(true);
    document.documentElement.lang = next;
    let active = true;
    // A failed catalog must not hold the page back: it retries on its own.
    void loadMessageRegions(next, routeMessageRegions(window.location.pathname)).then(() => {
      if (active) setMessagesReady(true);
    });
    return () => { active = false; };
  }, []);

  React.useEffect(() => {
    if (hydrated) void loadMessageRegions(locale, routeMessageRegions(pathname));
  }, [hydrated, locale, pathname]);

  // The markets are one click apart, so their text is ready before the click.
  React.useEffect(() => {
    if (!messagesReady) return;
    const timer = window.setTimeout(() => void loadMessageRegions(locale, MARKET_REGIONS), 3_000);
    return () => window.clearTimeout(timer);
  }, [messagesReady, locale]);

  React.useEffect(() => {
    let active = true;
    const loadRate = async () => {
      try {
        const response = await fetch("/v1/market/config", { cache: "no-store" });
        if (!response.ok) throw new Error("market FX rate unavailable");
        const config = await response.json() as { usdCnyRateMicros?: number; fxRateFresh?: boolean };
        if (!active) return;
        const rate = config.usdCnyRateMicros;
        const fresh = config.fxRateFresh === true
          && Number.isSafeInteger(rate) && rate! >= 1_000_000 && rate! <= 20_000_000;
        const effectiveRate = fresh ? rate! : DEFAULT_USD_CNY_RATE_MICROS;
        const nextCurrency = fresh ? readStoredDisplayCurrency() : "USD";
        setMarketMoneyDisplay(nextCurrency, effectiveRate, fresh);
        setFxRateMicros(effectiveRate);
        setFxRateFresh(fresh);
        setDisplayCurrencyState(nextCurrency);
      } catch {
        if (!active) return;
        setMarketMoneyDisplay("USD", DEFAULT_USD_CNY_RATE_MICROS, false);
        setFxRateFresh(false);
        setDisplayCurrencyState("USD");
      }
    };
    void loadRate();
    const timer = window.setInterval(() => void loadRate(), 15 * 60_000);
    return () => { active = false; window.clearInterval(timer); };
  }, []);

  const setDisplayCurrency = React.useCallback((currency: DisplayCurrency) => {
    if (currency === "CNY" && !fxRateFresh) return;
    writeStoredDisplayCurrency(currency);
    setMarketMoneyDisplay(currency, fxRateMicros, fxRateFresh);
    setDisplayCurrencyState(currency);
  }, [fxRateFresh, fxRateMicros]);

  const setLocale = React.useCallback((nextLocale: AppLocale) => {
    writeStoredLocale(nextLocale);
    wantedLocale.current = nextLocale;
    // Switch once everything on screen has its text in the new language.
    void loadUsedRegions(nextLocale).then(() => {
      if (wantedLocale.current !== nextLocale) return;
      document.documentElement.lang = nextLocale;
      setLocaleState(nextLocale);
    });
  }, []);

  const t = React.useCallback(
    (key: MessageKey, values?: Record<string, string | number>) => {
      if (!hydrated && typeof window !== "undefined") return "";
      const current = messageCatalog(locale)[key];
      const other = messageCatalog(locale === "en" ? "zh-CN" : "en")[key];
      if (current === undefined) requestMessage(locale, key);
      const template = current ?? other;
      return template ? interpolate(template, values) : "";
    },
    // The version changes only when text read too early has arrived.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [locale, hydrated, catalogVersion],
  );

  const value = React.useMemo(() => ({
    locale, setLocale, displayCurrency, setDisplayCurrency,
    fxRateFresh, fxRateMicros, fxRateLabel: formatUsdCnyRate(fxRateMicros), messagesReady, t,
  }), [locale, setLocale, displayCurrency, setDisplayCurrency, fxRateFresh, fxRateMicros, messagesReady, t]);

  return (
    <LocaleContext.Provider value={value}>
      <I18nProvider locale={locale}>{children}</I18nProvider>
    </LocaleContext.Provider>
  );
}

export function useLocaleText() {
  const value = React.useContext(LocaleContext);
  if (!value) throw new Error("useLocaleText must be used within LocaleProvider");
  return value;
}
