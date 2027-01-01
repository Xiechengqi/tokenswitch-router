"use client";

import { formatPercent, type TFn } from "@/components/dashboard/share-dashboard-utils";
import type { AppLocale } from "@/lib/i18n";
import type { ShareUsageByEmailResponse } from "@/lib/types";
import { compactTokens } from "@/lib/utils";
import { formatUsdMicros } from "@/lib/usd-micros";

/** Cache hit rate of a row: cache reads over all prompt tokens, `null` with none. */
export function usageRowHitRate(row: { inputTokens: number; cacheReadTokens: number }) {
  const prompt = row.inputTokens + row.cacheReadTokens;
  return prompt > 0 ? row.cacheReadTokens / prompt : null;
}

export function visibleShareEmailUsage(
  usage: ShareUsageByEmailResponse | null,
  shareId: string,
  period: string,
  loading: boolean,
  error: string,
): ShareUsageByEmailResponse | null {
  return !loading && !error && usage?.shareId === shareId && usage.period === period
    ? usage
    : null;
}

export function ShareUsageEquivalent({
  amount,
  coverage,
  t,
  summary = false,
}: {
  amount: string | null;
  coverage: number;
  t: TFn;
  summary?: boolean;
}) {
  const partial = amount !== null && coverage < 100;
  const coverageLabel = Math.floor(Math.max(0, Math.min(100, coverage)) * 10) / 10;
  const hint = amount === null
    ? t("dashboard.usageEmail.unpriced")
    : partial
      ? `${t("dashboard.usageEmail.equivalentHint")} ${t("dashboard.usageEmail.pricedCoverage", { percent: coverageLabel })}`
      : t("dashboard.usageEmail.equivalentHint");
  return (
    <span className={summary ? "max-w-full wrap-anywhere text-right font-medium text-foreground" : "block text-[10px] font-normal text-muted-foreground"} title={hint}>
      {summary ? `${t("dashboard.usageEmail.equivalentUsd")} ` : null}
      {amount === null ? "—" : `≈ ${amount}`}
      {partial ? <span className="text-amber-700"> · {coverageLabel}%</span> : null}
    </span>
  );
}

export function ShareUsageTable({
  usage,
  t,
  locale,
}: {
  usage: ShareUsageByEmailResponse;
  t: TFn;
  locale: AppLocale;
}) {
  const roleLabel = (role: string) => {
    if (role?.startsWith("token_market")) return t("nav.tokenMarketTab");
    if (role === "owner") return t("dashboard.usageEmail.role.owner");
    if (role === "shareto") return t("dashboard.usageEmail.role.shareto");
    if (role === "gateway") return t("dashboard.usageEmail.role.gateway");
    if (role === "deprecated") return t("dashboard.usageEmail.role.deprecated");
    return role || "-";
  };
  const metrics = [
    ["input", t("dashboard.usageEmail.input")],
    ["output", t("dashboard.usageEmail.output")],
    ["cacheRead", t("dashboard.userLimit.byModel.cacheRead")],
    ["cacheWrite", t("dashboard.userLimit.byModel.cacheWrite")],
    ["hit", t("dashboard.usageEmail.hit")],
  ] as const;
  const rows = usage.rows.map((row, index) => {
    const hitRate = usageRowHitRate(row);
    return {
      key: `${row.email}:${index}`,
      email: row.email,
      role: roleLabel(row.role),
      input: compactTokens(row.inputTokens, locale),
      output: compactTokens(row.outputTokens, locale),
      cacheRead: compactTokens(row.cacheReadTokens, locale),
      cacheWrite: compactTokens(row.cacheCreationTokens, locale),
      hit: hitRate === null ? "-" : formatPercent(hitRate),
      total: compactTokens(row.totalTokens, locale),
      percent: `${Math.round(row.percent)}%`,
      equivalent: (
        <ShareUsageEquivalent
          amount={formatUsdMicros(row.equivalentUsdMicros, locale)}
          coverage={row.pricedCoveragePercent}
          t={t}
        />
      ),
    };
  });
  return <>
    <ul role="list" className="min-w-0 divide-y rounded-md border border-slate-300 text-xs sm:hidden">
      {rows.map((row) => (
        <li key={row.key} className="grid min-w-0 gap-2 p-2">
          <div className="flex min-w-0 items-start gap-2 wrap-anywhere">
            <dl className="min-w-0 flex-1">
              <dt className="sr-only">{t("dashboard.usageEmail.email")}</dt>
              <dd className="font-medium">{row.email}</dd>
              <dt className="sr-only">{t("dashboard.usageEmail.role")}</dt>
              <dd className="text-muted-foreground">{row.role}</dd>
            </dl>
            <dl className="grid max-w-[65%] grid-cols-[1fr_auto] gap-x-2 text-right font-mono">
              <dt className="sr-only">{t("dashboard.usageEmail.total")}</dt>
              <dd className="whitespace-nowrap font-semibold">{row.total}</dd>
              <dt className="sr-only">{t("dashboard.usageEmail.percent")}</dt>
              <dd className="whitespace-nowrap">{row.percent}</dd>
              <dt className="sr-only">{t("dashboard.usageEmail.equivalentUsd")}</dt>
              <dd className="col-span-2">{row.equivalent}</dd>
            </dl>
          </div>
          <dl className="flex flex-wrap gap-x-3 gap-y-1">
            {metrics.map(([key, label]) => (
              <div key={key} className="flex items-baseline gap-1">
                <dt className="text-muted-foreground">
                  {key === "hit" ? (
                    <>
                      <span aria-hidden>{label}</span>
                      <span className="sr-only">{t("dashboard.usageEmail.hitHint")}</span>
                    </>
                  ) : label}
                </dt>
                <dd className="whitespace-nowrap font-mono">{row[key]}</dd>
              </div>
            ))}
          </dl>
        </li>
      ))}
    </ul>
    <div className="hidden sm:block overflow-hidden rounded-md border">
      <table className="w-full table-fixed border-collapse text-[11px]">
        <colgroup>
          <col className="w-[21%]" />
          <col className="w-[11%]" />
          <col className="w-[8%]" />
          <col className="w-[8%]" />
          <col className="w-[8%]" />
          <col className="w-[8%]" />
          <col className="w-[8%]" />
          <col className="w-[17%]" />
          <col className="w-[11%]" />
        </colgroup>
        <thead className="bg-muted/50 text-left font-mono uppercase tracking-[0.08em] text-muted-foreground">
          <tr>
            <th className="px-1.5 py-2">{t("dashboard.usageEmail.email")}</th>
            <th className="px-1.5 py-2">{t("dashboard.usageEmail.role")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.input")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.output")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.cacheRead")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.cacheWrite")}</th>
            <th className="px-1.5 py-2 text-right" title={t("dashboard.usageEmail.hitHint")}>{t("dashboard.usageEmail.hit")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.total")}</th>
            <th className="px-1.5 py-2 text-right">{t("dashboard.usageEmail.percent")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.key} className="border-t">
              <td className="whitespace-normal break-all px-1.5 py-2 font-medium leading-4">{row.email}</td>
              <td className="break-words px-1.5 py-2 text-muted-foreground">{row.role}</td>
              {metrics.map(([key]) => (
                <td key={key} className="overflow-hidden px-1.5 py-2 text-right font-mono">{row[key]}</td>
              ))}
              <td className="px-1.5 py-2 text-right font-mono font-semibold">
                <div>{row.total}</div>
                {row.equivalent}
              </td>
              <td className="overflow-hidden px-1.5 py-2 text-right font-mono">{row.percent}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  </>;
}
