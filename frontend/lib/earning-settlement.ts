import { DAY, remaining } from "../components/market/daily/model";
import { messages, type MessageKey } from "./i18n";
import { sellerClaimHref } from "./market-todos";
import type { MarketProviderArrival, MarketProviderFinance, MarketProviderHold, MarketProviderIncomeDay, MarketProviderIncomeDayItem, MarketServiceDispute } from "./market-wallet-api";
import { roundWalletUnits } from "./market-wallet-money";
import { canWriteDisputeNote } from "./service-dispute";

type Translate = (key: MessageKey, values?: Record<string, string | number>) => string;
type IncomeRow = MarketProviderIncomeDay | MarketProviderIncomeDayItem;
const markets = { share: "Share", client: "Client", token: "Token" };
const utcDay = (at: string | number) => new Date(at).toISOString().slice(0, 10);

/** A poll replaces the newest days without dropping pages the seller already opened. */
export function mergeIncomeDays(previous: MarketProviderIncomeDay[], fresh: MarketProviderIncomeDay[]) {
  const byDay = new Map(previous.map(day => [day.day, day]));
  for (const day of fresh) byDay.set(day.day, day);
  return [...byDay.values()].sort((a, b) => b.day.localeCompare(a.day));
}

export function incomeText(locale: string, t: Translate, now: number) {
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeZone: "UTC" });
  const short = new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", timeZone: "UTC" });
  const today = utcDay(now);

  function groupArrivals(arrivals: MarketProviderArrival[] = []) {
    let processing = 0n;
    const scheduled: MarketProviderArrival[] = [];
    for (const arrival of arrivals) {
      if (arrival.date < today) processing += BigInt(arrival.amountUnits);
      else scheduled.push(arrival);
    }
    return { processing, scheduled };
  }

  function creditDate(day: string | null) {
    if (day === null || day < today) return t("earningSettlement.processing");
    return day === today ? t("earningSettlement.today") : short.format(new Date(day));
  }

  function schedule(next: MarketProviderFinance["next"], upcoming?: MarketProviderArrival[]) {
    const { processing, scheduled } = groupArrivals(upcoming);
    const rows = processing ? [{ date: null, amountUnits: String(processing) }, ...scheduled] : scheduled;
    const help = t("earningSettlement.help");
    const single = rows[0] ?? (next && { date: utcDay(next.at), amountUnits: next.amountUnits });
    if (rows.length > 1 || !single) return { rows, text: help };
    const { date: day, amountUnits } = single;
    const key = day === null || day < today ? "earningSettlement.nextProcessing" : day === today ? "earningSettlement.nextToday" : "earningSettlement.next";
    const credit = t(key, { amount: roundWalletUnits(amountUnits, 2), date: creditDate(day) });
    return { rows: [], amountUnits, text: credit + (locale === "zh-CN" ? "" : " ") + help };
  }

  // Older responses only report the pending amount and earliest timestamp.
  function legacyPendingText(row: IncomeRow, held: bigint) {
    if (!row.unlockAt) return t("earningSettlement.pending");
    const day = utcDay(row.unlockAt);
    if (day < today) return t(held ? "earningSettlement.restProcessing" : "earningSettlement.processing");
    if (day === today) return t("earningSettlement.arrivesToday");
    const date = creditDate(day);
    if (held && held + BigInt(row.pendingUnits) < BigInt(row.netUnits)) {
      return t("marketProviderFinance.pendingArrives", { amount: roundWalletUnits(row.pendingUnits, 2), date });
    }
    return t(held ? "marketProviderFinance.restArrives" : "marketProviderFinance.arrives", { date });
  }

  function scheduledText(batches: MarketProviderArrival[], rest: boolean) {
    const first = batches[0].date;
    const start = creditDate(first);
    if (batches.length === 1) {
      if (first === today) return t(rest ? "earningSettlement.restToday" : "earningSettlement.arrivesToday");
      return t(rest ? "earningSettlement.remaining" : "marketProviderFinance.arrives", { date: start });
    }
    const end = creditDate(batches[batches.length - 1].date);
    if (batches.length === 2 && !rest) {
      return t("earningSettlement.twoDates", {
        start, end,
        first: roundWalletUnits(batches[0].amountUnits, 2), second: roundWalletUnits(batches[1].amountUnits, 2),
      });
    }
    return t(rest ? "earningSettlement.restBatches" : "earningSettlement.batches", { start, end, count: batches.length });
  }

  function state(row: IncomeRow) {
    const held = BigInt(row.restrictedUnits);
    const pending = BigInt(row.pendingUnits);
    if (held > 0n && held === BigInt(row.netUnits)) return { tone: "warning", text: t("earningSettlement.restricted") } as const;
    if (held > 0n || pending > 0n) {
      const parts = [];
      const creditedUnits = row.arrivals ? row.creditedUnits ?? "0" : "0";
      const credited = BigInt(creditedUnits) > 0n;
      if (held) parts.push(t("marketProviderFinance.partFrozen", { amount: roundWalletUnits(row.restrictedUnits, 2) }));
      if (credited) parts.push(t("earningSettlement.partCredited", { amount: roundWalletUnits(creditedUnits, 2) }));
      if (pending && row.arrivals?.length) {
        const { processing, scheduled } = groupArrivals(row.arrivals);
        if (processing) {
          parts.push(scheduled.length
            ? t("earningSettlement.partProcessing", { amount: roundWalletUnits(String(processing), 2) })
            : t(parts.length ? "earningSettlement.restProcessing" : "earningSettlement.processing"));
        }
        if (scheduled.length) parts.push(scheduledText(scheduled, parts.length > 0));
      } else if (pending) parts.push(legacyPendingText(row, held));
      else if (!credited) parts.push(t("marketProviderFinance.restCredited"));
      return { tone: held ? "warning" : "neutral", text: parts.join(" · ") } as const;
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

  function holdText(hold: MarketProviderHold, now: number, dispute?: MarketServiceDispute): { title: string; detail?: string; href?: string; action?: string } {
    const { reasonKind, label, lots, claimId, market, day, deadlineMs } = hold;
    if (reasonKind === "dispute" && (label || dispute)) {
      return {
        title: t("marketProviderFinance.disputeTitle", { label: label || dispute?.serviceName || t("marketWallet.disputes.service") }),
        href: dispute && `#service-dispute-${dispute.id}`,
        action: dispute && t(canWriteDisputeNote(dispute, "seller") ? "marketProviderFinance.disputeReply" : "common.view"),
      };
    }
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
    creditDate,
    schedule,
    holds(holds: MarketProviderHold[], now: number, disputes: MarketServiceDispute[] = []) {
      const due = (h: MarketProviderHold) => h.stage === "seller" ? h.deadlineMs ?? Infinity : Infinity;
      const byId = new Map(disputes.map(item => [item.id, item]));
      return [...holds].sort((a, b) => due(a) - due(b)).map(h => ({ ...h, ...holdText(h, now, byId.get(h.reasonRef)) }));
    },
    next(next: MarketProviderFinance["next"], upcoming?: MarketProviderFinance["upcoming"]) {
      return schedule(next, upcoming).text;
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
