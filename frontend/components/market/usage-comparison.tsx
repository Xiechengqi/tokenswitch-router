"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";

import { burnTimes, quotaCovers, type Burn } from "./actual-price";
import { modelName } from "./token/model-groups";

export type RouterEstimate = { input: number; output: number; thinkingOff: boolean | number };
export type UsageComparison = {
  model: string;
  hidden: number | null;
  inputHigh: boolean;
  outputHigh: boolean;
  ratio: number | null;
  /** What the finding does to the cost. Missing from an older Router. */
  burn?: number | null;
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

/** A list price and its estimate. It breaks between the two, never inside. */
export function PriceParts({ parts }: { parts: string[] }) {
  return parts.map((part, i) => (
    <React.Fragment key={part}>
      {i ? " · " : null}
      <span className="inline-block">{part}</span>
    </React.Fragment>
  ));
}

type BurnProps = {
  item: { burnMilli?: Burn; whole?: boolean; usageComparison?: UsageComparison | null };
  dailyUsd?: number;
  /** Paid by use, so there is no quota to compare with. */
  token?: boolean;
  /** Next to a price that is about to be paid. */
  sorting?: boolean;
};

/** The comparison row and the full note use the same quota and wording. */
export function burnNoteText({ item, dailyUsd = 0, token }: BurnProps, t: ReturnType<typeof useLocaleText>["t"]) {
  const burn = item.burnMilli;
  if (burn == null) return null;
  const times = burnTimes(burn);
  const model = item.usageComparison ? modelName(item.usageComparison.model) : "";
  const amount = quotaCovers(dailyUsd, burn);
  const quota = "$" + dailyUsd.toLocaleString("en-US", { maximumFractionDigits: 2 });
  return token
    ? t("market.usage.billed", { times })
    : item.whole
      ? t("market.usage.whole", { times, model })
      : amount
        ? t("market.usage.covers", { quota, amount, model })
        : t("market.usage.coversLittle", { quota, model });
}

/** What a usage finding means for the buyer. Nothing without one. */
export function BurnNote(props: BurnProps) {
  const { t } = useLocaleText();
  const text = burnNoteText(props, t);
  if (text === null) return null;
  return (
    <span className="col-span-full mt-1 block min-w-0 max-w-full basis-full rounded-md bg-amber-50 px-2 py-1 text-xs font-medium leading-5 tabular-nums text-amber-900 [overflow-wrap:anywhere]">
      {text}
      {props.sorting ? <span className="block font-normal">{t("market.usage.sorting")}</span> : null}
    </span>
  );
}

export function UsageTrend({ value, showModel, pooled, wrap }: {
  value?: UsageComparison | null;
  showModel?: boolean;
  wrap?: boolean;
  /** Several sellers stand behind this row; the figures are of one of them. */
  pooled?: boolean;
}) {
  const { t, locale } = useLocaleText();
  if (!value) return null;
  const high = value.inputHigh || value.outputHigh;
  if (!high && (value.hidden == null || value.hidden < 0.1)) return null;
  const label = t(value.inputHigh && value.outputHigh ? "market.usage.both" : value.inputHigh ? "market.usage.input" : "market.usage.output");
  const text = high
    ? value.ratio == null ? label : t(pooled ? "market.usage.pooledHigh" : "market.usage.high", { label, ratio: value.ratio.toLocaleString(locale, { maximumFractionDigits: 1 }) })
    : t(pooled ? "market.usage.pooledHidden" : "market.usage.hidden", { percent: Math.round(value.hidden! * 100) });
  // Mostly cheap cache reads: many Tokens, hardly any money.
  const cheap = high && value.burn != null && value.burn < 1.05;
  const detail = showModel ? modelName(value.model) + " · " + text : text;
  return (
    <span title={detail} className={"col-span-full mt-1 block min-w-0 max-w-full text-xs tabular-nums " +
      (wrap ? "whitespace-normal [overflow-wrap:anywhere] " : "truncate ") +
      (high ? "rounded-md bg-slate-100 px-2 py-1 font-medium " + (cheap ? "text-slate-600" : "text-amber-800") : "text-slate-600")}>
      {text}{showModel && <span> · {modelName(value.model)}</span>}
      {cheap ? <span className="block font-normal">{t("market.usage.cheap")}</span> : null}
    </span>
  );
}
