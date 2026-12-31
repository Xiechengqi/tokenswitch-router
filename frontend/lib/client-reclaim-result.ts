import { ApiError } from "@/lib/api";
import type { ClientReclaimCompensation } from "@/lib/client-termination";
import type { MessageKey, MessageValues } from "@/lib/i18n";
import { formatWalletUnits } from "@/lib/market-wallet-money";

type Translate = (key: MessageKey, values?: MessageValues) => string;

/** While it is open, `capUnits` is what the seller's income from this rental can still pay. */
export const canContestReclaim = (value: ClientReclaimCompensation) => value.state === "contestable" && value.capUnits !== "0";

/** Where the compensation for an early reclaim stands. The seller and the Owner read the same text. */
export function reclaimResultText(value: ClientReclaimCompensation, buyer: boolean, locale: string, t: Translate) {
  const money = (units: string) => formatWalletUnits(units, "$", locale);
  const key = (state: string) => t(`clientTermination.reclaim.${state}.${buyer ? "buyer" : "seller"}` as MessageKey, {
    amount: money(value.paidUnits),
    cap: money(value.capUnits),
    date: value.contestUntil ? new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(value.contestUntil)) : "—",
  });
  const paid = BigInt(value.paidUnits);
  switch (value.state) {
    case "paid": {
      if (paid === 0n) return key("empty");
      const short = paid < BigInt(value.capUnits) ? t("clientTermination.reclaim.short", { cap: money(value.capUnits) }) : "";
      return [key("paid"), short].filter(Boolean).join(locale === "zh-CN" ? "" : " ");
    }
    case "resolved":
      return key(paid === 0n ? "declined" : "awarded");
    case "contestable":
      return key(canContestReclaim(value) || !buyer ? "contestable" : "empty");
    case "contested":
    case "expired":
      return key(value.state);
    default:
      return t("clientTermination.reclaim.pending");
  }
}

const contestErrors = new Map<string, MessageKey>([
  ["CLIENT_RECLAIM_NOT_CONTESTABLE", "clientTermination.reclaim.notContestable"],
  ["CLIENT_RECLAIM_CONTEST_EXPIRED", "clientTermination.reclaim.contestExpired"],
  ["CLIENT_RECLAIM_NOTHING_REFUNDABLE", "clientTermination.reclaim.nothingLeft"],
]);
export function reclaimContestError(cause: unknown, t: Translate) {
  const known = cause instanceof ApiError ? contestErrors.get(cause.code || "") : undefined;
  return known ? t(known) : cause instanceof Error ? cause.message : String(cause);
}
