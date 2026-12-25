/** One model's settled money on one UTC day, as the ledger reports it. */
export type DailyRow = { day: number; model: string; requests: number; units: string };

export const DAYS = 30;
/** What the chart can show. */
export const RANGES = [7, 30] as const;
/** A week, until there is something older to see. */
export const rangeFor = (days: Day[]) => (days.slice(0, -7).some((d) => d.total > 0n) ? 30 : 7);
/** Fixed order: neighbours in a stack stay apart for color-blind readers too. */
export const PALETTE = ["#257de0", "#f47230", "#00b894", "#f2a600", "#ee7fac", "#008a17", "#6a4ce2"];
export const REST_COLOR = "#94a3b8";

export type Series = { model: string; color: string };
export type Part = { model: string; color: string; units: bigint };
export type Day = { day: number; total: bigint; requests: number; parts: Part[] };

/**
 * Which models get a color. It depends on the account's whole history, never on
 * the current filter, so a model keeps its color while the list is narrowed.
 */
export function seriesOf(models: { model: string; monthUnits: string; requests: number }[]): Series[] {
  const totals = new Map<string, { units: bigint; requests: number }>();
  for (const m of models) {
    const old = totals.get(m.model) ?? { units: 0n, requests: 0 };
    totals.set(m.model, { units: old.units + BigInt(m.monthUnits), requests: old.requests + m.requests });
  }
  return [...totals]
    .sort(([a, x], [b, y]) =>
      x.units !== y.units ? (y.units > x.units ? 1 : -1) : y.requests - x.requests || (a < b ? -1 : 1),
    )
    .slice(0, PALETTE.length)
    .map(([model]) => model)
    .sort()
    .map((model, i) => ({ model, color: PALETTE[i] }));
}

/** Thirty columns ending today. Models without a color share the last part, named "". */
export function trend(rows: DailyRow[], today: number, series: Series[]): Day[] {
  return Array.from({ length: DAYS }, (_, i) => {
    const day = today - DAYS + 1 + i;
    const here = rows.filter((r) => r.day === day);
    const known = series.map((s) => ({
      ...s,
      units: here.filter((r) => r.model === s.model).reduce((n, r) => n + BigInt(r.units), 0n),
    }));
    const total = here.reduce((n, r) => n + BigInt(r.units), 0n);
    const rest = total - known.reduce((n, p) => n + p.units, 0n);
    return {
      day,
      total,
      requests: here.reduce((n, r) => n + r.requests, 0),
      parts: [...known, { model: "", color: REST_COLOR, units: rest }].filter((p) => p.units > 0n),
    };
  });
}

const DOLLAR = 8_640_000n;

/** The top of the axis: the next 1, 2 or 5 step that fits, from one cent up. */
export function axisTop(max: bigint) {
  let step = DOLLAR / 100n;
  for (;;) {
    for (const k of [1n, 2n, 5n]) if (step * k >= max) return step * k;
    step *= 10n;
  }
}
