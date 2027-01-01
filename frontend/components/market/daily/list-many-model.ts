import { STEP, type Candidate, type Terms, type Words } from "./model";
import { DEFAULT_SHARE_RATE_MILLI, type SharedTerms } from "./spare";

export const MAX_BATCH = 50;
export const MAX_TOTAL = 100_000;
export type Progress = "waiting" | "sending" | "listed" | { error: unknown };

type Choice = Pick<Candidate, "shareId" | "shareName" | "currentIssue">;

/** Candidates are already in spare-quota order. Prefer a healthy Share even
 * when an offline one was first. An empty pool is per Share (spare.rs). */
export function defaultSelection(shares: Choice[], pools: ReadonlyMap<string, string>) {
  const first = new Map<string, Choice>();
  for (const share of shares) {
    const pool = pools.get(share.shareId);
    if (pool && (!first.has(pool) || (first.get(pool)?.currentIssue && !share.currentIssue))) first.set(pool, share);
  }
  const checked: string[] = [];
  const sharedWith = new Map<string, string>();
  for (const { shareId, currentIssue } of shares) {
    const pool = pools.get(shareId);
    const other = pool && first.get(pool);
    if (other && other.shareId !== shareId) sharedWith.set(shareId, other.shareName || other.shareId);
    else if (pool !== undefined && !currentIssue && checked.length < MAX_BATCH) checked.push(shareId);
  }
  return { checked, sharedWith };
}

export function commonRate(rates: number[]) {
  return rates.length && rates.every(rate => rate === rates[0]) ? rates[0] : DEFAULT_SHARE_RATE_MILLI;
}

export function totalError(total: number, min: number, w: Words) {
  if (total < min) return w(`每天至少要卖 $${min}，才能满足最少购买额。`, `Sell at least $${min} per day to cover the smallest purchase.`);
  if (!Number.isInteger(total) || total > MAX_TOTAL || total % STEP)
    return w(`请填 $${STEP} 的整数倍，最多 $100,000。`, `Enter a multiple of $${STEP}, up to $100,000.`);
}

export function dailyTerms(shared: SharedTerms, totalDailyUsd: number, rateMilli: number, search: Candidate["webSearch"]): Terms {
  return { ...shared, totalDailyUsd, rateMilli, whole: false, allowWebSearch: !!search?.pricePicos && (shared.allowWebSearch ?? true) };
}

export function remainingSelection(submitted: string[], progress: ReadonlyMap<string, Progress>) {
  return submitted.filter(id => progress.get(id) !== "listed");
}
