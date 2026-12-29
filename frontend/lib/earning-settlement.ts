import { DAY, remaining } from "../components/market/daily/model";
import { messages, type MessageKey } from "./i18n";
import { sellerClaimHref } from "./market-todos";
import type { MarketProviderFinance, MarketProviderHold, MarketProviderIncomeDay, MarketProviderIncomeDayItem } from "./market-wallet-api";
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

  function state(row: MarketProviderIncomeDay | MarketProviderIncomeDayItem) {
    const held = BigInt(row.restrictedUnits);
    const pending = BigInt(row.pendingUnits);
    const at = row.unlockAt && short.format(new Date(row.unlockAt));
    if (held > 0n) {
      if (held === BigInt(row.netUnits)) return { tone: "warning", text: t("earningSettlement.restricted") } as const;
      const amount = t("marketProviderFinance.partFrozen", { amount: roundWalletUnits(row.restrictedUnits, 2) });
      const rest = pending === 0n ? t("marketProviderFinance.restCredited")
        : !at ? t("earningSettlement.pending")
        : held + pending === BigInt(row.netUnits) ? t("marketProviderFinance.restArrives", { date: at })
        : t("marketProviderFinance.pendingArrives", { amount: roundWalletUnits(row.pendingUnits, 2), date: at });
      return { tone: "warning", text: `${amount} · ${rest}` } as const;
    }
    if (pending > 0n) {
      const text = at ? t("marketProviderFinance.arrives", { date: at }) : t("earningSettlement.pending");
      return { tone: "neutral", text } as const;
    }
    if ("items" in row ? row.items.length && row.items.every(item => item.state === "refunded") : row.state === "refunded") {
      return { tone: "neutral", text: t("earningSettlement.refunded") } as const;
    }
    return { tone: "success", text: t("earningSettlement.credited") } as const;
  }

  function source({ kind, market }: MarketProviderIncomeDayItem) {
    if (kind === "platform_cover") return t("market.platformCover");
    if (kind === "share_daily") return t("marketProviderFinance.shareDaily");
    if (kind === "token_order") return t("marketProviderFinance.tokenOrder");
    if (kind === "share_termination") return t("shareTermination.income");
    if (kind === "client_termination") return t("clientTermination.compensationIncome");
    return [market && markets[market], t("clientTermination.serviceIncome")].filter(Boolean).join(" · ");
  }

  function holdText(hold: MarketProviderHold, now: number): { title: string; detail?: string; href?: string } {
    const { reasonKind, label, lots, claimId, market, day, deadlineMs } = hold;
    if (reasonKind === "claim" && market && claimId && day != null) {
      const title = t("marketProviderFinance.claimTitle", {
        label: label || markets[market], date: short.format(day * DAY), problem: t(`market.claim.${hold.problem ?? "other"}`),
      });
      if (hold.stage === "owner") return { title, detail: t("marketProviderFinance.awaitAdmin") };
      if (!deadlineMs || deadlineMs <= now) return { title, detail: t("market.claim.expired") };
      const time = remaining(deadlineMs - now, (zh, en) => locale === "zh-CN" ? zh : en);
      return { title, detail: t("marketProviderFinance.claimDeadline", { time }), href: sellerClaimHref(market, claimId) };
    }
    if (reasonKind === "review") {
      const count = t(lots === 1 ? "marketProviderFinance.reviewOne" : "marketProviderFinance.reviewMany", { count: lots });
      return { title: `${label || "Share"} · ${count}`, detail: t("marketProviderFinance.reviewHelp") };
    }
    const key = `marketProviderFinance.holdReason.${reasonKind}`;
    const reason = t(key in messages.en ? key as MessageKey : "marketProviderFinance.holdReason.other");
    return { title: `${reason} · ${t("marketProviderFinance.holdLots", { count: lots })}` };
  }

  return {
    state,
    holds(holds: MarketProviderHold[], now: number) {
      const due = (h: MarketProviderHold) => h.stage === "seller" ? h.deadlineMs ?? Infinity : Infinity;
      return [...holds].sort((a, b) => due(a) - due(b)).map(h => ({ ...h, ...holdText(h, now) }));
    },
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
    source,
    headings(item: MarketProviderIncomeDayItem) {
      const name = item.label || item.sourceId || t("marketProviderFinance.unknownSource");
      const type = source(item);
      return item.market === "client" && item.kind === "platform_cover" ? [type, name] : [name, type];
    },
    formula(item: MarketProviderIncomeDayItem, format: (raw: string) => string) {
      if (item.kind === "platform_cover") return `+${format(item.netUnits)}`;
      return t(item.market === "token" ? "marketProviderFinance.tokenFormula" : "marketProviderFinance.itemFormula", {
        gross: format(item.grossUnits), refunds: format(item.refundedUnits), fee: format(item.commissionUnits), net: format(item.netUnits),
      });
    },
  };
}
