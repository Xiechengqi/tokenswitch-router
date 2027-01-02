/** What an upstream account leaves unused, and what the listing form starts
 * with. Only its owner gets these figures; none of them limits anything. */
import { cost, STEP, type Candidate, type Capacity, type Policy, type Terms, type Words } from "./model";

export type Spare = {
  capacityDailyUsd: number;
  /** Without what buyers use. */
  usedDailyUsd: number;
  /** Sold or listed on any Share of the account. */
  committedDailyUsd: number;
  spareDailyUsd: number;
  /** 0 when that is less than the smallest purchase. */
  suggestDailyUsd: number;
  days: number;
  partial: boolean;
};
export type SpareSum = { accounts: number; dailyUsd: number; shareId: string | null };
export const DEFAULT_SHARE_RATE_MILLI = 50;

const usd = (value: number) => "$" + value.toLocaleString("en-US");

/** The most unused account first, then those without a figure, then what cannot be sold. */
export function idleFirst<T extends Pick<Candidate, "spare">>(shares: T[], blocked: (share: T) => unknown): T[] {
  const rank = (share: T) => (blocked(share) ? -2 : share.spare?.spareDailyUsd ?? -1);
  return [...shares].sort((a, b) => rank(b) - rank(a));
}

export const idleText = (spare: Spare | null | undefined, w: Words) =>
  spare?.spareDailyUsd ? w(` · 每天约闲 ${usd(spare.spareDailyUsd)}`, ` · about ${usd(spare.spareDailyUsd)} a day unused`) : "";

export function median(values: number[]) {
  if (!values.length) return;
  const sorted = [...values].sort((a, b) => a - b);
  const half = sorted.length >> 1;
  return sorted.length % 2 ? sorted[half] : Math.round((sorted[half - 1] + sorted[half]) / 2);
}

/** What the form shows for a Share until the seller changes it. */
export function startTerms(share: Pick<Candidate, "shareId" | "spare">, policy: Pick<Policy, "minDailyUsd">, peers: number[]) {
  return {
    shareId: share.shareId,
    totalDailyUsd: share.spare?.suggestDailyUsd || Math.max(30, Math.ceil(policy.minDailyUsd / STEP) * STEP),
    rateMilli: median(peers) ?? DEFAULT_SHARE_RATE_MILLI,
  };
}

export type SharedTerms = Omit<Terms, "totalDailyUsd" | "rateMilli" | "whole">;

export function sharedTerms(policy: Pick<Policy, "minDailyUsd">): SharedTerms {
  return { allowSevenDays: true, minDailyUsd: Math.max(15, policy.minDailyUsd), trialEnabled: true };
}

/** The same 30-day estimate for one Share or several at the same rate. */
export function listingSummary(totals: number[], rate: number | null, bps?: number) {
  const total = totals.reduce((sum, amount) => sum + amount, 0);
  const full = rate === null ? null : cost(total, rate);
  const fee = full !== null && bps !== undefined ? (full * BigInt(bps)) / 10_000n : null;
  return { count: totals.length, total, full, fee, net: full === null || fee === null ? null : full - fee };
}

/** `own` is what the listing being edited already takes from the account; a new one has none. */
export function spareText(
  { spare, capacity, total, least, own }: { spare: Spare | null | undefined; capacity: Capacity | null; total: number; least: number; own?: number },
  w: Words,
): { text?: string; warning?: string } {
  if (!spare)
    return {
      text: capacity
        ? w(`这个账号每天大约能供 ${usd(capacity.dailyUsd)}，但用量记录还不到 3 天。先从少的开始，卖得好再加。`,
          `This account can serve about ${usd(capacity.dailyUsd)} a day, but there are fewer than 3 days of usage yet. Start small and add more if it sells.`)
        : w("还没测出这个账号每天能供多少，先从少的开始，卖得好再加。", "It is not known yet how much this account can serve a day. Start small and add more if it sells."),
    };
  const { capacityDailyUsd: capacityUsd, usedDailyUsd: used, days } = spare;
  const others = spare.committedDailyUsd - (own ?? 0);
  const left = own === undefined ? spare.spareDailyUsd : Math.max(0, capacityUsd - used - others);
  const short = own === undefined && left < least;
  if (short && used * 5 >= capacityUsd * 4)
    return { warning: w(`近 ${days} 天几乎用满，卖出后可能要给买家退款。`, `Almost all of it was used in the last ${days} days. Buyers may have to be refunded.`) };
  const text = [
    w(`这个账号每天大约能供 ${usd(capacityUsd)}，近 ${days} 天日均用掉 ${usd(used)}，`, `This account can serve about ${usd(capacityUsd)} a day. You used ${usd(used)} a day over the last ${days} days`)
      + (others > 0 ? w(`已挂出 ${usd(others)}，`, `, ${usd(others)} is already listed`) : "")
      + (left ? w(`还闲着约 ${usd(left)}。`, ` and about ${usd(left)} is unused.`) : w("没有闲着的。", " and nothing is unused.")),
  ];
  if (own === undefined && total === spare.suggestDailyUsd)
    text.push(w("已按闲置的八成填好，可以改。", "80% of that is filled in; you can change it."));
  if (spare.partial) text.push(w("部分用量没有价格，实际闲置可能更少。", "Some usage has no price, so less may be unused."));
  return {
    text: text.join(w("", " ")),
    warning: short
      ? w(`闲置的不够最低一份 ${usd(least)}，卖出后可能要给买家退款。`, `That is less than the smallest purchase of ${usd(least)}. Buyers may have to be refunded.`)
      : total > left
        ? w(`比闲置的多 ${usd(total - left)}，用完时系统会自动给买家退款。`, `${usd(total - left)} more than is unused. Buyers are refunded automatically when it runs out.`)
        : undefined,
  };
}

/** Next to the button that lists another Share. */
export const moreIdle = (sum: SpareSum | undefined, w: Words) =>
  sum?.accounts
    ? w(`还有 ${sum.accounts} 个账号每天约闲 ${usd(sum.dailyUsd)}`,
      `${sum.accounts === 1 ? "1 more account has" : `${sum.accounts} more accounts have`} about ${usd(sum.dailyUsd)} a day unused`)
    : "";

/** The sentence on the home page, and where its link leads. */
export function idleAccounts(sum: SpareSum | undefined, w: Words) {
  if (!sum?.accounts || !sum.shareId) return;
  return {
    text: w(`你有 ${sum.accounts} 个账号每天约闲着 ${usd(sum.dailyUsd)} 额度，没用完就作废。`,
      `${sum.accounts === 1 ? "1 of your accounts has" : `${sum.accounts} of your accounts have`} about ${usd(sum.dailyUsd)} of quota a day unused. What is left expires.`),
    href: "/share-market/?view=selling&focus=" + encodeURIComponent(sum.shareId),
  };
}
