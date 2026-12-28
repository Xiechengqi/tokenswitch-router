"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";

import { modelName } from "./token/model-groups";

export type RouterEstimate = { input: number; output: number; thinkingOff: boolean | number };
export type UsageComparison = {
  model: string;
  hidden: number | null;
  inputHigh: boolean;
  outputHigh: boolean;
  ratio: number | null;
};

export function UsageLine({ input, output, estimate }: {
  input: number;
  output: number;
  estimate?: RouterEstimate | null;
}) {
  const { t, locale } = useLocaleText();
  // Refused before a model ran: there is nothing to compare.
  if (!estimate && !input && !output) return null;
  const n = (value: number) => value.toLocaleString(locale);
  const hidden = estimate && !estimate.thinkingOff ? output - estimate.output : 0;
  return (
    <p className="min-w-0 text-xs leading-5 tabular-nums text-slate-600 [overflow-wrap:anywhere]">
      {estimate ? t("market.usage.line", {
        input: n(input), output: n(output), countedIn: n(estimate.input), countedOut: n(estimate.output),
        rest: hidden > 0 ? t("market.usage.reasoning", { count: n(hidden) }) : "",
      }) : t("market.usage.missing")}
    </p>
  );
}

export function UsageTrend({ value, showModel, pooled, highOnly }: {
  value?: UsageComparison | null;
  showModel?: boolean;
  /** Several sellers stand behind this row; the figures are of one of them. */
  pooled?: boolean;
  /** In a list, a Share without a finding needs no extra line. */
  highOnly?: boolean;
}) {
  const { t, locale } = useLocaleText();
  if (!value) return null;
  const high = value.inputHigh || value.outputHigh;
  if (!high && (highOnly || value.hidden == null || value.hidden < 0.1)) return null;
  const label = t(value.inputHigh && value.outputHigh ? "market.usage.both" : value.inputHigh ? "market.usage.input" : "market.usage.output");
  const text = high
    ? value.ratio == null ? label : t(pooled ? "market.usage.pooledHigh" : "market.usage.high", { label, ratio: value.ratio.toLocaleString(locale, { maximumFractionDigits: 1 }) })
    : t(pooled ? "market.usage.pooledHidden" : "market.usage.hidden", { percent: Math.round(value.hidden! * 100) });
  const detail = showModel ? modelName(value.model) + " · " + text : text;
  return (
    <span title={detail} className={"col-span-full mt-1 block min-w-0 max-w-full truncate text-xs tabular-nums " +
      (high ? "rounded-md bg-slate-100 px-2 py-1 font-medium text-amber-800" : "text-slate-600")}>
      {text}{showModel && <span> · {modelName(value.model)}</span>}
    </span>
  );
}
