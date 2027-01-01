"use client";

import * as React from "react";
import type { useLocaleText } from "@/components/i18n/locale-provider";
import { PROVIDER_INCOME_HREF } from "@/lib/dashboard-nav";
import { shareDisplayName } from "@/lib/share-display-name";
import type {
  AccountUsagePeriod, AccountUsageResponse, ProviderUsageResponse,
  UsageBreakdown, UsageCacheMiss, UsageModelRow, UsageSummary, UsageValue, UsageWait,
} from "@/lib/types";
import { formatUsdMicros, parseUsdMicros } from "@/lib/usd-micros";
import { compactTokens, cn, formatNumber } from "@/lib/utils";

export const USAGE_PERIODS: readonly AccountUsagePeriod[] = ["24h", "7d", "30d"];
export const usageHeading = "text-xs font-semibold uppercase tracking-wide text-slate-500";
export type Translate = ReturnType<typeof useLocaleText>["t"];

export function UsageChips<T extends string>({ options, value, onChange, label, text }: {
  options: readonly T[];
  value: T;
  onChange: (value: T) => void;
  label: string;
  text: (value: T) => string;
}) {
  return (
    <div role="group" aria-label={label} className="flex flex-wrap items-center gap-1">
      {options.map((item) => (
        <button key={item} type="button" aria-pressed={value === item} onClick={() => onChange(item)}
          className={cn(
            "inline-flex h-9 shrink-0 items-center whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
            value === item ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
          )}>
          {text(item)}
        </button>
      ))}
    </div>
  );
}

function usageAmount(raw?: string | null, lowerBound = false) {
  const micros = parseUsdMicros(raw);
  if (micros == null) return null;
  // A tiny lower bound cannot also be an upper bound.
  if (micros > 0n && micros < 10_000n) {
    return lowerBound ? formatUsdMicros(micros, "en-US", { maximumFractionDigits: 6 }) : "<$0.01";
  }
  return formatUsdMicros(micros, "en-US");
}

export function formatUsageValue(raw?: string | null, lowerBound = false) {
  const value = usageAmount(raw, lowerBound);
  return value && lowerBound ? `≥ ${value}` : value;
}

export function modelName(model: string, t: Translate) {
  return !model || model === "unknown" ? t("account.usage.unknown") : model;
}

export function providerAmount(row: ValueRow, total: UsageValue, t: Translate) {
  if (!row.totalTokens) return t("account.providerUsage.empty");
  const value = formatUsageValue(row.usdMicros, row.unpriced);
  if (!value) return t("account.providerUsage.noPrice");
  const amount = parseUsdMicros(row.usdMicros);
  const grand = parseUsdMicros(total.usdMicros);
  if (total.unpriced || row.unpriced || !grand || amount == null) return value;
  const n = amount > 0n && amount * 100n < grand ? "<1" : Math.round(percent(amount, grand));
  return t("account.providerUsage.percent", { value, n });
}

function ProviderSplit({ usage, t }: { usage: ProviderUsageResponse; t: Translate }) {
  const { split } = usage;
  if (!split || !usage.totalTokens) return null;
  const parts = [
    [split.owner, t("account.providerUsage.self")],
    [split.others, t(split.others.count === 1 ? "account.providerUsage.oneOther" : "account.providerUsage.others",
      { n: formatNumber(split.others.count) })],
    [split.tokenMarket, t("account.providerUsage.tokenMarket")],
    [split.unnamed, t("account.providerUsage.unnamedShort")],
  ] as const;
  return (
    <div className="mt-0.5 flex min-w-0 flex-wrap gap-x-3 gap-y-1 text-xs leading-5 text-slate-700">
      {parts.filter(([group]) => group.totalTokens > 0).map(([group, label]) => (
        <span key={label} className="whitespace-nowrap">
          {label}<strong className="ml-1 font-semibold">{providerAmount(group, usage, t)}</strong>
        </span>
      ))}
    </div>
  );
}

export function UsageTotalsStrip({ totals, t }: { totals: UsageSummary | ProviderUsageResponse; t: Translate }) {
  const value = usageAmount(totals.usdMicros, totals.unpriced);
  const names = (totals.unpricedModels || []).map((model) => modelName(model, t)).join(", ");
  const provider = "installations" in totals ? totals : null;
  const [before, after] = (provider ? t("account.providerUsage.official", { center: "|" })
    : t("account.usage.official", { wallet: "|" })).split("|");
  const link = provider ? t("account.nav.providerSettings") : t("account.usage.balance");
  return (
    <section className="grid min-w-0 grid-cols-2 items-start gap-4 rounded-xl border border-border bg-card p-4 tabular-nums md:grid-cols-[minmax(0,1fr)_auto_auto] md:gap-8">
      <div className="col-span-2 grid min-w-0 gap-1.5 md:col-span-1">
        {value ? (
          <div className="whitespace-nowrap text-2xl font-semibold tracking-tight text-slate-900 sm:text-3xl">
            {totals.unpriced ? `≥ ${value}` : t("account.usage.about", { value })}
          </div>
        ) : (
          <p className="text-sm text-slate-600">{t(totals.totalTokens ? "account.usage.noPrices" : "account.usage.empty")}</p>
        )}
        {(value || (provider && totals.totalTokens > 0)) && (
          <p className="text-xs leading-5 text-slate-600">
            {before}<a href={provider ? PROVIDER_INCOME_HREF : "/account/wallet/"} aria-label={link}
              className="font-medium text-primary hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
              {provider ? link : link.toLowerCase()}
            </a>{after}
          </p>
        )}
        {provider && <ProviderSplit usage={provider} t={t} />}
        {value && names && (
          <p className="break-words text-xs leading-5 text-amber-800">{t("account.usage.partial", { value, models: names })}</p>
        )}
      </div>
      <div>
        <div className={usageHeading}>{t("account.usage.tokens")}</div>
        <div className="mt-1 text-lg font-semibold" title={formatNumber(totals.totalTokens)}>{compactTokens(totals.totalTokens)}</div>
      </div>
      <div>
        <div className={usageHeading}>{t("account.usage.requests")}</div>
        <div className="mt-1 text-lg font-semibold">{totals.requests == null ? "—" : formatNumber(totals.requests)}</div>
      </div>
    </section>
  );
}

const SERIES = [
  { tokens: "inputTokens", amount: "inputUsdMicros", color: "#0052FF", label: "account.usage.input" },
  { tokens: "outputTokens", amount: "outputUsdMicros", color: "#0d9488", label: "account.usage.output" },
  { tokens: "cacheReadTokens", amount: "cacheReadUsdMicros", color: "#94a3b8", label: "account.usage.cacheRead" },
  { tokens: "cacheCreationTokens", amount: "cacheWriteUsdMicros", color: "#f59e0b", label: "account.usage.cacheWrite" },
] as const;

function seriesValues(row: UsageBreakdown, money: boolean) {
  return SERIES.map(({ amount, tokens }) => money ? parseUsdMicros(row[amount]) ?? 0n : BigInt(row[tokens]));
}

// Only pixel proportions leave fixed-point arithmetic.
export function percent(part: bigint, total: bigint) {
  return total > 0n ? Number(part * 10000n / total) / 100 : 0;
}

export function UsageTokenMixBar({ totals, t }: { totals: UsageBreakdown & { cacheMiss?: UsageCacheMiss }; t: Translate }) {
  if (!totals.totalTokens) return null;
  const money = (parseUsdMicros(totals.usdMicros) ?? 0n) > 0n;
  const values = seriesValues(totals, money);
  const sum = values.reduce((a, b) => a + b, 0n);
  return (
    <section className="grid min-w-0 gap-3">
      <h3 className={usageHeading}>{t(money ? "account.usage.where" : "account.usage.tokens")}</h3>
      <div className="flex h-3 overflow-hidden rounded-full bg-slate-100" aria-hidden>
        {SERIES.map(({ tokens, color }, i) => values[i] > 0n && (
          <span key={tokens} className="min-w-px" style={{ background: color, width: percent(values[i], sum) + "%" }} />
        ))}
      </div>
      <div className="grid grid-cols-2 gap-3 text-xs tabular-nums sm:grid-cols-4">
        {SERIES.map(({ tokens, amount, color, label }, i) => (
          <div key={tokens} className="grid gap-1">
            <div className="flex items-center gap-1.5 text-slate-600">
              <span className="size-2 shrink-0 rounded-sm" style={{ background: color }} />
              {t(label)} <span>{Math.round(percent(values[i], sum))}%</span>
            </div>
            {totals.usdMicros != null && <strong className="whitespace-nowrap font-semibold">{formatUsageValue(totals[amount], totals.unpriced && totals[tokens] > 0)}</strong>}
            <span className="text-slate-600" title={formatNumber(totals[tokens])}>{compactTokens(totals[tokens])} {t("account.usage.tokens")}</span>
          </div>
        ))}
      </div>
      <CacheMissText miss={totals.cacheMiss} explain t={t} />
    </section>
  );
}

export function CacheMissText({ miss, explain, t }: { miss?: UsageCacheMiss; explain?: boolean; t: Translate }) {
  if (!miss?.count) return null;
  const n = formatNumber(miss.count);
  const extra = formatUsageValue(miss.extraUsdMicros, miss.unpriced);
  return (
    <span className="flex min-w-0 flex-wrap gap-x-2 text-xs leading-5 text-amber-800">
      <span>{t(miss.count === 1 ? "account.usage.miss" : "account.usage.misses", { n })}
        {extra && <span className="whitespace-nowrap">{t("account.usage.extra", { value: extra })}</span>}
      </span>
      {explain && <span className="text-slate-600">{t("account.usage.estimate")}</span>}
    </span>
  );
}

export function usageDuration(ms: number, locale: string, secondsOnly = false) {
  const [unit, scale] = ms < 1000 && ms > 0 ? ["millisecond", 1] as const
    : !secondsOnly && ms >= 3600000 ? ["hour", 3600000] as const
    : !secondsOnly && ms >= 60000 ? ["minute", 60000] as const : ["second", 1000] as const;
  return new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "short", maximumFractionDigits: 1 }).format(ms / scale).replaceAll(" ", "\u00a0");
}

export function UsageWaitBar({ wait, market, t, locale }: {
  wait?: UsageWait; market?: boolean; t: Translate; locale: string;
}) {
  const heading = React.useId();
  if (!wait?.totalMs) return null;
  const parts = [
    { label: t("account.usage.first"), ms: wait.firstMs, color: "#0052FF" },
    { label: t("account.usage.output"), ms: wait.outputMs, color: "#0d9488" },
    ...(wait.unknownMs ? [{ label: t("account.usage.unknownWait"), ms: wait.unknownMs, color: "#94a3b8" }] : []),
  ].map((part) => ({ ...part, share: percent(BigInt(part.ms), BigInt(wait.totalMs)) }));
  const slow = wait.slowFirst + wait.slowOutput + wait.slowUnknown;
  return (
    <section className="grid min-w-0 gap-3 border-t border-slate-200 pt-5" aria-labelledby={heading}>
      <div className="flex flex-wrap items-center gap-2">
        <h3 id={heading} className={usageHeading}>{t("account.usage.waitTitle")}</h3>
        <span className="whitespace-nowrap text-sm font-semibold tabular-nums">{usageDuration(wait.totalMs, locale)}</span>
        <span className="text-xs text-slate-600">{t("account.usage.routerTime")}{market && t("account.usage.excludeMarket")}</span>
      </div>
      <div className="flex h-3 overflow-hidden rounded-full bg-slate-100" aria-hidden>
        {parts.map(({ label, share, color, ms }) => ms > 0 && (
          <span key={label} className="min-w-px" style={{ background: color, width: share + "%" }} />
        ))}
      </div>
      <div className="flex flex-wrap gap-x-6 gap-y-2 text-xs tabular-nums">
        {parts.map(({ label, share, color, ms }) => (
          <div className="grid gap-1" key={label}>
            <span className="flex items-center gap-1.5 text-slate-600">
              <span className="size-2 shrink-0 rounded-sm" style={{ background: color }} />{label}
            </span>
            <strong className="whitespace-nowrap font-semibold">{usageDuration(ms, locale)} · {Math.round(share)}%</strong>
          </div>
        ))}
      </div>
      {slow > 0 && <p className="text-xs leading-5 text-slate-600">
        {[
          t("account.usage.slowTotal", { n: formatNumber(slow, locale) }),
          wait.slowOutput > 0 && t("account.usage.slowOutput", { n: formatNumber(wait.slowOutput, locale) }),
          wait.slowFirst > 0 && t("account.usage.slowFirst", { n: formatNumber(wait.slowFirst, locale) }),
          wait.slowUnknown > 0 && t("account.usage.slowUnknown", { n: formatNumber(wait.slowUnknown, locale) }),
        ].filter(Boolean).join(t("account.usage.slowSeparator"))}
      </p>}
    </section>
  );
}

type ValueRow = UsageValue & { totalTokens: number };

function compareUsageValue(a: ValueRow, b: ValueRow) {
  const left = parseUsdMicros(a.usdMicros) ?? -1n;
  const right = parseUsdMicros(b.usdMicros) ?? -1n;
  return left === right ? b.totalTokens - a.totalTokens : left > right ? -1 : 1;
}

export function sortedModels(rows: UsageModelRow[]) {
  return rows.filter((row) => row.totalTokens > 0).sort(compareUsageValue);
}

const numberCell = "whitespace-nowrap px-1.5 py-2 text-right tabular-nums";
const detailCell = numberCell + " hidden @2xl:table-cell";

export function UsageTable({ label, models, t, children }: {
  label: string; models?: boolean; t: Translate; children: React.ReactNode;
}) {
  return (
    <div className="@container min-w-0 rounded-md border border-slate-300">
      <table className="w-full border-collapse text-[11px] @2xl:text-xs">
        <thead className="bg-slate-50 text-left text-slate-600">
          <tr>
            <th className="px-1.5 py-2">{label}</th>
            <th className={numberCell}>{t("account.usage.requests")}</th>
            {models && SERIES.map(({ label }) => <th key={label} className={detailCell}>{t(label)}</th>)}
            <th className={numberCell}>{t("account.usage.tokens")}</th>
            <th className={numberCell}>{t("account.usage.value")}</th>
          </tr>
        </thead>
        <tbody>{children}</tbody>
      </table>
    </div>
  );
}

export function UsageRow({ label, row, model, grand, t }: {
  label: React.ReactNode; row: ValueRow; model?: UsageModelRow; grand?: bigint; t: Translate;
}) {
  const value = parseUsdMicros(row.usdMicros);
  return (
    <tr className="border-t border-slate-200">
      <td className="w-full max-w-0 px-1.5 py-2 font-medium leading-4 [overflow-wrap:anywhere]">{label}</td>
      <td className={numberCell}>{row.requests == null ? "—" : formatNumber(row.requests)}</td>
      {model && SERIES.map(({ tokens }) => <td key={tokens} className={detailCell}>{compactTokens(model[tokens])}</td>)}
      <td className={numberCell}>{compactTokens(row.totalTokens)}</td>
      <td className={cn(numberCell, "font-semibold")}>
        {formatUsageValue(row.usdMicros, row.unpriced) ?? (row.totalTokens ? t("account.usage.noPrice") : "—")}
        {grand != null && grand > 0n && value != null && (
          <span className="ml-1 hidden font-normal text-slate-500 @lg:inline">({Math.round(percent(value, grand))}%)</span>
        )}
      </td>
    </tr>
  );
}

export function FailedUsage({ count, t }: { count?: number; t: Translate }) {
  return count ? <p className="text-xs text-slate-600">{t("account.usage.failed", { n: formatNumber(count) })}</p> : null;
}

export function UsageModelTable({ models, emptyRequests, total, t }: {
  models: UsageModelRow[]; emptyRequests?: number; total?: UsageValue; t: Translate;
}) {
  const rows = sortedModels(models);
  const grand = total ? (total.unpriced ? undefined : parseUsdMicros(total.usdMicros) ?? undefined)
    : rows.reduce((sum, row) => sum + (parseUsdMicros(row.usdMicros) ?? 0n), 0n);
  return (
    <>
      {rows.length ? (
        <UsageTable label={t("account.usage.model")} models t={t}>
          {rows.map((row) => <UsageRow key={row.model} label={modelName(row.model, t)} row={row} model={row} grand={grand} t={t} />)}
        </UsageTable>
      ) : <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">{t("account.usage.empty")}</p>}
      <FailedUsage count={emptyRequests} t={t} />
    </>
  );
}

export function UsageSourceTable({ usage, t }: { usage: AccountUsageResponse; t: Translate }) {
  const market = usage.tokenMarket;
  const rows = [...(usage.byShare ?? []), ...(market ? [market] : [])].sort(compareUsageValue);
  if (!rows.length) return null;
  return (
    <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-sources">
      <h3 className={usageHeading} id="usage-sources">{t("account.usage.bySource")}</h3>
      <UsageTable label={t("account.usage.source")} t={t}>
        {rows.map((row) => "shareId" in row ? (
          <UsageRow key={`share:${row.shareId}`} label={shareDisplayName(row, row.shareId)} row={row} t={t} />
        ) : (
          <UsageRow key="tokenMarket" row={row} t={t} label={(
            <span className="[overflow-wrap:normal]">
              {t("account.usage.market", { paid: formatUsageValue(row.paidUsdMicros) ?? "—" })}
            </span>
          )} />
        ))}
      </UsageTable>
    </section>
  );
}

export function bucketLabel(date: string, hourly: boolean) {
  if (!hourly) return date.slice(5, 10);
  return String(new Date(date).getHours()).padStart(2, "0") + ":00";
}

export function UsageTrendChart({ usage, t }: { usage: AccountUsageResponse | ProviderUsageResponse; t: Translate }) {
  const [unit, setUnit] = React.useState<"value" | "tokens">("value");
  const daily = usage.daily;
  const hourly = usage.bucketGranularity === "hour" || usage.period === "24h";
  const title = t(hourly ? "account.usage.hourly" : "account.consumerUsage.trend");
  const canPrice = usage.usdMicros != null;
  const money = canPrice && unit === "value";
  const bars = React.useMemo(() => (daily ?? []).map((row) => {
    const values = seriesValues(row, money);
    const label = bucketLabel(row.date, hourly);
    const total = money
      ? formatUsageValue(row.usdMicros, row.unpriced) ?? (row.totalTokens ? t("account.usage.noPrice") : formatUsageValue("0"))
      : compactTokens(row.totalTokens);
    const detail = SERIES.map(({ amount, tokens, label }) => {
      const value = money ? formatUsageValue(row[amount], row.unpriced && row[tokens] > 0) ?? "—" : compactTokens(row[tokens]);
      return t(label) + " " + value;
    });
    return { label, values, sum: values.reduce((a, b) => a + b, 0n), detail: [label, total, ...detail].join(" · ") };
  }), [daily, hourly, money, t]);
  if (!daily || !bars.length) return null;
  return (
    <section aria-labelledby="usage-trend" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h3 id="usage-trend" className={usageHeading}>{title}</h3>
        {canPrice && <UsageChips options={["value", "tokens"] as const} value={unit} onChange={setUnit}
          label={t("account.usage.unit")} text={(item) => t(`account.usage.${item}`)} />}
      </div>
      <UsageBars bars={bars} money={money} t={t} />
    </section>
  );
}

export function UsageBars({ bars, money, compact, t }: {
  bars: { label: string; sum: bigint; values: bigint[]; detail: string }[];
  money: boolean; compact?: boolean; t: Translate;
}) {
  const [active, setActive] = React.useState<number | null>(null);
  const max = bars.reduce((peak, bar) => bar.sum > peak ? bar.sum : peak, 0n);
  const ticks = new Set(Array.from({ length: 5 }, (_, i) => Math.round(i * (bars.length - 1) / 4)));
  return (
    <div className={cn("grid min-w-0 gap-2 text-[11px] tabular-nums text-slate-600",
      !compact && "rounded-xl border border-border bg-card p-3")}>
      <div>{money ? formatUsageValue(max.toString()) : compactTokens(Number(max))}</div>
      <div className={cn("flex min-w-0 gap-px border-y border-slate-200 pb-px sm:gap-1", compact ? "h-16" : "h-36")} onMouseLeave={() => setActive(null)}>
        {bars.map(({ values, detail }, i) => (
          <div key={i} role="img" aria-label={detail} tabIndex={0}
            onMouseEnter={() => setActive(i)} onFocus={() => setActive(i)} onBlur={() => setActive(null)}
            onPointerDown={() => setActive(i)}
            className={cn("flex min-w-0 flex-1 flex-col-reverse focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
              active != null && i !== active && "opacity-40")}>
            {values.map((n, j) => n > 0n && (
              <span key={j} className="min-h-px" style={{ height: percent(n, max) + "%", background: SERIES[j].color }} />
            ))}
          </div>
        ))}
      </div>
      <div className="relative h-4" aria-hidden>
        {bars.map(({ label }, i) => ticks.has(i) && (
          <span key={i} className={cn("absolute", i === 0 ? "left-0" : i === bars.length - 1 ? "right-0" : "-translate-x-1/2")}
            style={i > 0 && i < bars.length - 1 ? { left: (i + .5) / bars.length * 100 + "%" } : undefined}>
            {label}
          </span>
        ))}
      </div>
      {!compact && <div className="flex flex-wrap gap-x-4 gap-y-1">
        {SERIES.map(({ label, color }) => <span key={label} className="inline-flex items-center gap-1.5">
          <span className="size-2 rounded-sm" style={{ background: color }} />{t(label)}
        </span>)}
      </div>}
      <p className="min-h-4">{active == null ? t(compact ? "account.providerUsage.trendHint" : "account.usage.trendHint") : bars[active]?.detail}</p>
    </div>
  );
}
