import { parseJson } from "./api";
import { authFetch } from "./auth";
import { financeDeskHref } from "./finance-navigation";
import { downloadWalletCsv } from "./market-wallet-api";
import { formatWalletUnits } from "./market-wallet-money";

export type Period = { from: string; to: string; offset: string };
export type Totals = { count: number; grossMinor: number; creditMinor: number; feeMinor: number; reversedMinor: number };
type Received = { chain: string; currency: string; original: string | null; missing: number };
export type Group = Received & { token: string; totals: Totals };
export type Cost = { kind: "cover" | "shortfall"; count: number; units: string };
export type Receipts = {
  days: { date: string; groups: Group[]; costs: Cost[] }[];
  costs: Cost[];
  pending: (Received & { count: number; orders: string[] })[];
  total: Totals;
};
type Entry = Omit<Totals, "count"> & {
  orderId: string; email: string | null; time: string; original: string | null;
  hash: string | null; gatewayId: string | null; manual: boolean; totalReversedMinor: number;
  estimatedCostMinor: number; originalOrderId: string | null;
};
export type Matches = {
  orderId: string; email: string | null; status: string; createdAt: string; grossMinor: number;
  creditedAt: string | null; creditMinor: number; manual: boolean | null; buyerMatch: boolean;
}[];
export type Difference = {
  kind: "due" | "paid" | "fee" | "charge" | "refund" | "payout" | "held";
  expected: string; actual: string;
};

const DAY = 86400000;
const date = (ms: number) => new Date(ms).toISOString().slice(0, 10);
export const presets = ["today", "yesterday", "week", "month"] as const;
export type Preset = typeof presets[number];

export function receiptPeriod(from: string, to: string, offset?: string): Period | null {
  const start = Date.parse(from), end = Date.parse(to);
  if (![from, to].every(s => /^\d{4}-\d\d-\d\d$/.test(s) && Number.isFinite(Date.parse(s)) && date(Date.parse(s)) === s)
    || start > end || end - start >= 92 * DAY) return null;
  // Retain every midnight across daylight saving changes, including the exclusive end.
  const values = offset?.split(",").map(Number) ?? Array.from({ length: (end - start) / DAY + 2 },
    (_, i) => -new Date(date(start + i * DAY) + "T00:00:00").getTimezoneOffset());
  if ((values.length !== 1 && values.length !== (end - start) / DAY + 2)
    || values.some(v => !Number.isInteger(v) || v < -720 || v > 840)) return null;
  return { from, to, offset: [...new Set(values)].length === 1 ? String(values[0]) : values.join(",") };
}

export function presetPeriod(preset: Preset, now = new Date()) {
  const end = Date.UTC(now.getFullYear(), now.getMonth(), now.getDate()) - (preset === "yesterday" ? DAY : 0);
  return receiptPeriod(date(end - (preset === "month" ? 29 : preset === "week" ? 6 : 0) * DAY), date(end))!;
}

export function receiptHref(period: Period) {
  return financeDeskHref("receipts") + "&" + new URLSearchParams(period);
}

export function zoneLabel(offset: string) {
  return [...new Set(offset.split(","))].map(Number).map(n => {
    const minutes = Math.abs(n) % 60;
    return `UTC${n < 0 ? "-" : "+"}${Math.floor(Math.abs(n) / 60)}${minutes ? ":" + String(minutes).padStart(2, "0") : ""}`;
  }).join(" / ");
}

const root = "/v1/admin/market-finance/";
async function read<T>(path: string, query: Record<string, string>) {
  return parseJson<T>(await authFetch(root + path + "?" + new URLSearchParams(query), { cache: "no-store" }));
}

export const getReceipts = (period: Period) => read<Receipts>("receipts", period);
export const searchReceipts = (query: { q: string } | { orderId: string }) => read<Matches>("receipts/search", query);
export const getDifferences = (ids: string[]) => read<Record<string, Difference>>("cases/token-differences", { ids: ids.join(",") });
export const downloadReceipts = (period: Period, locale: string, count: number) =>
  downloadWalletCsv(root + "receipts.csv?" + new URLSearchParams({ ...period, locale }), `receipts-${period.from}-${period.to}.csv`, count);

export function getEntries(period: Period, day: string, group: Group, cursor?: string) {
  const index = (Date.parse(day) - Date.parse(period.from)) / DAY;
  const offset = period.offset.includes(",") ? period.offset.split(",").slice(index, index + 2).join(",") : period.offset;
  return read<{ items: Entry[]; nextCursor: string | null }>("receipts/entries", {
    from: day, to: day, offset, chain: group.chain, token: group.token, ...(cursor && { cursor }),
  });
}

/** Both sides in USD. A gap too small to show in USD falls back to ledger units. */
export function differenceAmounts({ expected, actual }: Difference) {
  const a = formatWalletUnits(expected), b = formatWalletUnits(actual);
  return a === b ? { a: `${a} (${expected})`, b: `${b} (${actual})` } : { a, b };
}
