/** Stable account-table order: work first, current service by expiry, history
 * newest first. Invalid/missing dates never poison Array.sort with NaN. */
export type AccountRecordOrder = { id: string; attention?: boolean; ended?: boolean; expiresAt?: string | null; updatedAt?: string | null };
const date = (raw: string | null | undefined, fallback: number) => {
  const value = raw ? Date.parse(raw) : NaN;
  return Number.isFinite(value) ? value : fallback;
};
export function compareAccountRecords(left: AccountRecordOrder, right: AccountRecordOrder): number {
  return Number(!!right.attention) - Number(!!left.attention)
    || Number(!!left.ended) - Number(!!right.ended)
    || (left.ended && right.ended
      ? date(right.updatedAt, 0) - date(left.updatedAt, 0)
      : date(left.expiresAt, Number.MAX_SAFE_INTEGER) - date(right.expiresAt, Number.MAX_SAFE_INTEGER))
    || left.id.localeCompare(right.id);
}

type ListingRead = { count?: number; error?: unknown };

/** A failed refresh keeps what was read, unless access was taken away. */
export function keptAfterFailure<T>(data: T | undefined, cause: unknown): T | undefined {
  const status = (cause as { status?: number } | null)?.status;
  return status === 401 || status === 403 ? undefined : data;
}

/** A missing or failed response never establishes that a market is empty. */
export function emptyListingMarkets(reads: Partial<Record<"share" | "token" | "client" | "legacy", ListingRead>>): string[] {
  const empty = (read?: ListingRead) => read?.count === 0 && !read.error;
  const markets = (["share", "token", "client"] as const).filter(key => empty(reads[key]));
  if (markets.length === 3) {
    if (!reads.legacy || empty(reads.legacy)) return ["all"];
    if (reads.legacy.count == null && !reads.legacy.error) return [];
  }
  return markets;
}

type ClientRow = { id: string; terminationId: string | null; listingId: string | null };

function clientFocus(rows: ClientRow[], focus?: string | null) {
  if (!focus) return null;
  return rows.find(row => row.id === focus || row.terminationId === focus)?.id
    ?? rows.find(row => row.listingId === focus)?.id ?? null;
}

export function clientHistoryFocus(current: ClientRow[], history: ClientRow[], focus?: string | null) {
  const currentKey = clientFocus(current, focus);
  const historyKey = currentKey ? null : clientFocus(history, focus);
  return { currentKey, historyKey, open: !!historyKey };
}
