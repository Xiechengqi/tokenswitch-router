import type { MessageKey } from "./i18n";
import type { MarketProviderFinance, MarketProviderIncomeDay, MarketProviderIncomeDayItem } from "./market-wallet-api";
import { roundWalletUnits } from "./market-wallet-money";

type Translate = (key: MessageKey, values?: Record<string, string | number>) => string;
const markets = { share: "Share", client: "Client", token: "Token" };

/** A poll replaces the newest days without dropping pages the seller already opened. */
export function mergeIncomeDays(previous: MarketProviderIncomeDay[], fresh: MarketProviderIncomeDay[]) {
  const byDay = new Map(previous.map(day => [day.day, day]));
  for (const day of fresh) byDay.set(day.day, day);
  return [...byDay.values()].sort((a, b) => b.day.localeCompare(a.day));
}

export function incomeText(locale: string, t: Translate) {
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeZone: "UTC" });
  const short = new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", timeZone: "UTC" });

  function state(day: MarketProviderIncomeDay) {
    if (BigInt(day.restrictedUnits) > 0n) {
      const partial = BigInt(day.restrictedUnits) < BigInt(day.netUnits);
      return { tone: "warning", text: t(partial ? "marketProviderFinance.partFrozen" : "earningSettlement.restricted") } as const;
    }
    if (BigInt(day.pendingUnits) > 0n) {
      const text = day.unlockAt ? t("marketProviderFinance.arrives", { date: short.format(new Date(day.unlockAt)) }) : t("earningSettlement.pending");
      return { tone: "neutral", text } as const;
    }
    if (day.items.length && day.items.every(item => item.state === "refunded")) {
      return { tone: "neutral", text: t("earningSettlement.refunded") } as const;
    }
    return { tone: "success", text: t("earningSettlement.credited") } as const;
  }

  return {
    next(next: MarketProviderFinance["next"]) {
      const help = t("earningSettlement.help");
      if (!next) return help;
      const credit = t("earningSettlement.next", { amount: roundWalletUnits(next.amountUnits, 2), date: short.format(new Date(next.at)) });
      return credit + (locale === "zh-CN" ? "" : " ") + help;
    },
    day(day: MarketProviderIncomeDay) {
      const parts = (["share", "client", "token"] as const)
        .filter(key => BigInt(day[`${key}Units`]) > 0n)
        .map(key => `${markets[key]} ${roundWalletUnits(day[`${key}Units`], 2)}`);
      return { date: date.format(new Date(day.day)), parts: parts.join(" · "), ...state(day) };
    },
    source({ kind, market }: MarketProviderIncomeDayItem) {
      if (kind === "share_daily") return t("marketProviderFinance.shareDaily");
      if (kind === "token_order") return t("marketProviderFinance.tokenOrder");
      if (kind === "share_termination") return t("shareTermination.income");
      if (kind === "client_termination") return t("clientTermination.compensationIncome");
      return [market && markets[market], t("clientTermination.serviceIncome")].filter(Boolean).join(" · ");
    },
    formula(item: MarketProviderIncomeDayItem, format: (raw: string) => string) {
      return t(item.market === "token" ? "marketProviderFinance.tokenFormula" : "marketProviderFinance.itemFormula", {
        gross: format(item.grossUnits), refunds: format(item.refundedUnits), fee: format(item.commissionUnits), net: format(item.netUnits),
      });
    },
  };
}
