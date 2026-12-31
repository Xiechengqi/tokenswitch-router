// One column on phones: two columns at ~180px each turn the provider line, the price and
// the seat rows into unreadable stubs, and the market's whole job is comparing those.
export const MARKET_SHARE_CARD_GRID_CLASS =
  "grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 md:grid-cols-3 xl:grid-cols-4";

export function MarketShareCardMetric({
  label,
  value,
  title,
  warning,
}: {
  label: string;
  value: string;
  title?: string;
  /** Shown under the number when the sample behind it is too thin to trust. */
  warning?: string;
}) {
  return (
    <div className="min-w-0">
      <dt className="truncate text-[11px] text-muted-foreground">{label}</dt>
      <dd className="truncate text-[11px] font-semibold tabular-nums text-foreground" title={title}>{value}</dd>
      {warning ? (
        <p className="truncate text-[10px] leading-4 text-amber-700" title={warning}>{warning}</p>
      ) : null}
    </div>
  );
}
