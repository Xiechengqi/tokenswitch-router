"use client";
/* Small controls shared by the supplier, model and custom source dialogs. */
import * as React from "react";
import { Alert } from "@heroui/react";
import { apiIds, apiNames } from "./endpoints";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { discountText, editDiscount, priceBadge, rate, type DiscountDraft } from "./pricing";
import { field, muted, tab, useWords, type Api, type Rates, type Words } from "./common";

const apps = { responses: "Codex", chat: "Codex", messages: "Claude", gemini: "Gemini" };
/** Which buyer APIs a supplier, or one of its models, accepts. */
export function ApiRules({
  max,
  value,
  set,
  nested = false,
}: {
  max: Api[];
  value: Api[];
  set: (apis: Api[]) => void;
  /** The heading already stands above. */
  nested?: boolean;
}) {
  const w = useWords();
  return (
    <fieldset className="min-w-0">
      <legend className={nested ? "sr-only" : "mb-1 " + muted}>{w("接收的 API", "Accepted APIs")}</legend>
      <div className="flex flex-wrap gap-x-5">
        {apiIds
          .filter((id) => max.includes(id))
          .map((id) => (
            <label key={id} className="flex min-h-9 cursor-pointer items-center gap-2 text-sm">
              <input
                type="checkbox"
                checked={value.includes(id)}
                onChange={(e) => set(apiIds.filter((v) => (v === id ? e.target.checked : value.includes(v))))}
              />
              <span className="font-medium text-slate-900">{apiNames[id]}</span>
              <span className={muted}>{apps[id]}</span>
            </label>
          ))}
      </div>
      {!value.length && (
        <Alert status="warning">{w("未选择 API，将停止接收新订单。", "No API selected. New orders stop.")}</Alert>
      )}
    </fieldset>
  );
}

/** An empty optional price inherits the supplier discount, or leaves a key uncapped. */
export function Discount({
  label, value, set, fallback, optional, autoFocus, base,
}: {
  label: string;
  value: DiscountDraft;
  set: (draft: DiscountDraft) => void;
  fallback?: number;
  optional?: boolean;
  autoFocus?: boolean;
  base?: Rates;
}) {
  const w = useWords();
  const unit = useLocaleText().locale === "zh-CN" ? "折" : "%";
  const ppm = value.ppm === null && optional ? fallback : value.ppm;
  return (
    <span className="inline-flex min-w-0 flex-wrap items-center gap-1.5 text-sm text-slate-600">
      <span className="inline-flex items-center gap-1.5">
        <input
          className={field + " w-28 tabular-nums"}
          inputMode="decimal"
          autoComplete="off"
          autoFocus={autoFocus}
          aria-label={label + w("（折）", " (% of list)")}
          aria-invalid={value.ppm === undefined || (!optional && !ppm)}
          placeholder={fallback ? discountText({ ppm: fallback }, unit) : optional ? w("不限价", "No cap") : undefined}
          value={discountText(value, unit)}
          onChange={(e) => set(editDiscount(e.target.value, unit))}
        />
        {w("折", "% of list")}
      </span>
      {/* Below list, a 折 field already reads as its own price. */}
      {ppm && (unit === "%" || ppm >= 1_000_000) ? <span aria-live="polite" className="text-xs tabular-nums">{priceBadge(ppm, w)}</span> : null}
      {base && ppm ? (
        <span className="basis-full text-xs tabular-nums [overflow-wrap:anywhere]">
          {w("每百万 Token 输入 / 输出", "In / out per 1M tokens")} · {rate(base.input, ppm)} / {rate(base.output, ppm)}
        </span>
      ) : null}
    </span>
  );
}

/** Marks a model that does not follow its supplier. */
export function Own({ ppm }: { ppm: number }) {
  const w = useWords();
  return (
    <span className="ml-1.5 inline-block whitespace-nowrap rounded-md bg-sky-100 px-1.5 text-xs font-medium leading-5 tabular-nums text-sky-800">
      {w("单独", "Own")} · {priceBadge(ppm, w)}
    </span>
  );
}
export function discountError(w: Words) {
  return w("请输入 0.00001 到 1000 折，最多五位小数。", "Enter 0.0001% to 10000% of list, with up to four decimals.");
}
export function BadDiscount() {
  return <Alert status="warning">{discountError(useWords())}</Alert>;
}

export function Choices({ label, items }: { label: string; items: [string, React.ReactNode, boolean, () => void][] }) {
  const id = React.useId();
  return (
    <div role="group" aria-labelledby={id} className="grid gap-1">
      <span id={id} className={muted}>
        {label}
      </span>
      <div className="flex flex-wrap gap-1.5">
        {items.map(([key, text, on, choose]) => (
          <button key={key} type="button" aria-pressed={on} className={tab(on)} onClick={choose}>
            {text}
          </button>
        ))}
      </div>
    </div>
  );
}
