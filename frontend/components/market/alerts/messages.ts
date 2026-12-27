/* Copy and criteria helpers for market stock alerts. Criteria text is
 * bilingual through the `w` function the caller passes in. */

export type AlertCriteria = Record<string, unknown>;
export type AlertMarket = "token" | "share" | "client" | "voucher";

export const MARKET_ALERT_LIMIT = 10;
/** Guest intent in sessionStorage: created automatically once signed in. */
export const MARKET_ALERT_INTENT_KEY = "tokenswitch_router_market_alert_intent_v1";
export const MARKET_ALERT_INTENT_MS = 10 * 60_000;

export type MarketAlert = {
  id: string;
  market: AlertMarket;
  criteria: AlertCriteria;
  status: "active" | "notified" | "cancelled" | "expired";
  createdMs: number;
  expiresMs: number;
  notifiedMs: number | null;
};

/** Canonical key order matches the backend exactly: byte equality is equality. */
export function canonicalAlertCriteria(market: AlertMarket, criteria: AlertCriteria): AlertCriteria {
  if (market === "token") {
    return typeof criteria.model === "string" && criteria.model ? { model: criteria.model } : {};
  }
  if (market === "voucher") {
    return typeof criteria.amountUsd === "number" && Number.isSafeInteger(criteria.amountUsd) && criteria.amountUsd >= 1 && criteria.amountUsd <= 1000
      ? { amountUsd: criteria.amountUsd }
      : {};
  }
  if (market === "share") {
    const out: AlertCriteria = {};
    if (typeof criteria.dailyUsd === "number") out.dailyUsd = criteria.dailyUsd;
    if (typeof criteria.provider === "string" && criteria.provider) out.provider = criteria.provider;
    out.whole = criteria.whole === true;
    return out;
  }
  if (typeof criteria.country === "string" && criteria.country) return { country: criteria.country.toUpperCase() };
  if (typeof criteria.continent === "string" && criteria.continent) return { continent: criteria.continent };
  return {};
}

export function sameAlertCriteria(market: AlertMarket, a: AlertCriteria, b: AlertCriteria) {
  const canon = (value: AlertCriteria) => {
    const entries = Object.entries(value).sort(([x], [y]) => x.localeCompare(y));
    return JSON.stringify(Object.fromEntries(entries));
  };
  return canon(canonicalAlertCriteria(market, a)) === canon(canonicalAlertCriteria(market, b));
}

export type AlertWords = (zh: string, en: string) => string;

export type AlertTextNames = {
  /** Family key to display name, e.g. the shop filter's own naming. */
  providerName?: (key: string) => string;
  /** ISO code to localized country name (Intl.DisplayNames on the page). */
  countryName?: (code: string) => string;
};

/** One condition as a natural short phrase: “每天 $30 的 Claude”, “整租
 * Claude”, “美国的 Client” — English “Claude, $30 a day”. */
export function alertCriteriaText(market: AlertMarket, criteria: AlertCriteria, w: AlertWords, names?: AlertTextNames): string {
  if (market === "token") {
    return typeof criteria.model === "string" && criteria.model
      ? w(`模型 ${criteria.model}`, `Model ${criteria.model}`)
      : w("任何模型", "Any model");
  }
  if (market === "voucher") {
    return typeof criteria.amountUsd === "number"
      ? w(`够 $${criteria.amountUsd} 的卡密`, `Vouchers for $${criteria.amountUsd} or more`)
      : w("任意卡密", "Any voucher card");
  }
  if (market === "share") {
    const provider = typeof criteria.provider === "string" && criteria.provider
      ? (names?.providerName?.(criteria.provider) ?? criteria.provider)
      : "";
    const daily = typeof criteria.dailyUsd === "number" ? criteria.dailyUsd : "?";
    if (criteria.whole === true) {
      return provider ? w(`整租 ${provider}`, `A whole ${provider} Share`) : w("整租 Share", "A whole Share");
    }
    return provider
      ? w(`每天 $${daily} 的 ${provider}`, `${provider}, $${daily} a day`)
      : w(`每天 $${daily}`, `$${daily} a day`);
  }
  if (typeof criteria.country === "string" && criteria.country) {
    const country = names?.countryName?.(criteria.country) ?? criteria.country;
    return w(`${country}的 Client`, `A Client in ${country}`);
  }
  if (typeof criteria.continent === "string" && criteria.continent) {
    return w(`${continentText(criteria.continent, w)}的 Client`, `A Client in ${continentText(criteria.continent, w)}`);
  }
  return w("任何地区的 Client", "A Client anywhere");
}

export function continentText(continent: string, w: AlertWords): string {
  switch (continent) {
    case "asia": return w("亚洲", "Asia");
    case "europe": return w("欧洲", "Europe");
    case "north_america": return w("北美洲", "North America");
    case "south_america": return w("南美洲", "South America");
    case "oceania": return w("大洋洲", "Oceania");
    case "africa": return w("非洲", "Africa");
    default: return w("其他地区", "Other regions");
  }
}

export type StoredAlertIntent = {
  market: AlertMarket;
  criteria: AlertCriteria;
  at: number;
};

export function writeAlertIntent(intent: StoredAlertIntent) {
  try {
    sessionStorage.setItem(MARKET_ALERT_INTENT_KEY, JSON.stringify(intent));
  } catch {
    /* The intent is only a convenience. */
  }
}

export function readAlertIntent(now = Date.now()): StoredAlertIntent | null {
  try {
    const raw = sessionStorage.getItem(MARKET_ALERT_INTENT_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as StoredAlertIntent;
    if (!value || typeof value !== "object") return null;
    if (!["token", "share", "client", "voucher"].includes(value.market)) return null;
    if (!value.criteria || typeof value.criteria !== "object" || Array.isArray(value.criteria)) return null;
    if (typeof value.at !== "number" || now - value.at > MARKET_ALERT_INTENT_MS) return null;
    return value;
  } catch {
    return null;
  }
}

export function clearAlertIntent() {
  try {
    sessionStorage.removeItem(MARKET_ALERT_INTENT_KEY);
  } catch {
    /* The intent is only a convenience. */
  }
}

/** Exact voucher stock-alert notification copy, shared by the bell tests and rendering. */
export function voucherAlertNotificationText(criteria: AlertCriteria, w: AlertWords): { title: string; body: string } {
  const amount = typeof criteria.amountUsd === "number" ? criteria.amountUsd : 0;
  return {
    title: w("卡密有货了", "Vouchers are on sale"),
    body: amount
      ? w(`有够 $${amount} 的卡密在售，去看看。先到先得，不预留。`, `Vouchers for $${amount} or more are on sale. First come, first served; nothing is reserved.`)
      : w("有卡密在售，去看看。先到先得，不预留。", "Vouchers are on sale. First come, first served; nothing is reserved."),
  };
}
