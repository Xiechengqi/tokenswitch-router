import type { RentalQuota, ShareMarketSubscription } from "@/lib/types";

const DIGITS = /^\d+$/;
const units = (value: string | number | null | undefined) =>
  value != null && DIGITS.test(String(value)) ? BigInt(value) : null;

/** Share of `total`, 0–100 with two decimals. A positive amount never rounds to zero. */
function percentOf(value: bigint, total: bigint) {
  if (total <= 0n || value <= 0n) return 0;
  return Math.min(100, Math.max(0.01, Number((value * 10_000n) / total) / 100));
}

export type RentalBalance = {
  /** Plan allowance plus the full size of every pack still running. */
  total: string;
  remaining: string;
  /** What is left of each source, after requests that are still settling. */
  base: string;
  extra: string;
  held: string;
  percent: number;
  basePercent: number;
  extraPercent: number;
  heldPercent: number;
};

/**
 * Splits a rental's allowance for the meter. Usage draws on the plan first and
 * then on packs, so in-flight reservations come out in the same order. Null
 * when the seat is unlimited or the Client has not reported usage.
 */
export function rentalBalance(
  q: Pick<RentalQuota, "limit" | "used" | "extra" | "pending" | "orders">,
  nowMs: number,
): RentalBalance | null {
  const limit = units(q.limit), used = units(q.used);
  if (limit == null || used == null) return null;
  const extraLeft = units(q.extra) ?? 0n;
  const pending = units(q.pending) ?? 0n;
  const packs = (q.orders ?? []).reduce(
    (sum, order) => order.status === "active" && order.endMs > nowMs ? sum + (units(order.amount) ?? 0n) : sum,
    0n,
  );
  const baseLeft = used >= limit ? 0n : limit - used;
  const held = pending > baseLeft + extraLeft ? baseLeft + extraLeft : pending;
  const heldFromBase = held > baseLeft ? baseLeft : held;
  const base = baseLeft - heldFromBase;
  const extra = extraLeft - (held - heldFromBase);
  // A pack that expired between the snapshot and now must not push the bar past 100%.
  const total = limit + (packs > extraLeft ? packs : extraLeft);
  return {
    total: total.toString(),
    remaining: (base + extra).toString(),
    base: base.toString(),
    extra: extra.toString(),
    held: held.toString(),
    percent: percentOf(base + extra, total),
    basePercent: percentOf(base, total),
    extraPercent: percentOf(extra, total),
    heldPercent: percentOf(held, total),
  };
}

/** The one-time trial budget. Null for a time-only trial or unreported usage. */
export function trialBalance(trial: ShareMarketSubscription["trial"] | null) {
  if (!trial || trial.phase !== "trial") return null;
  const usd = trial.valueAllowanceUsdMicros != null;
  const total = units(usd ? trial.valueAllowanceUsdMicros : trial.tokenAllowance);
  const remaining = units(usd ? trial.valueRemainingUsdMicros : trial.tokensRemaining);
  if (!total || remaining == null) return null;
  return { usd, total: total.toString(), remaining: remaining.toString(), percent: percentOf(remaining, total) };
}

/** "12 days", "5 hours", "8 minutes": the largest whole unit left. */
export function durationText(ms: number, locale: string) {
  const minutes = Math.max(1, Math.ceil(ms / 60_000));
  const [value, unit] = minutes >= 1_440
    ? [Math.floor(minutes / 1_440), "day"]
    : minutes >= 60 ? [Math.floor(minutes / 60), "hour"] : [minutes, "minute"];
  return new Intl.NumberFormat(locale, { style: "unit", unit: unit as string, unitDisplay: "long" }).format(value as number);
}
