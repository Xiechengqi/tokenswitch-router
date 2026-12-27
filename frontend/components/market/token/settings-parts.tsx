"use client";
/* Small controls shared by the supplier, model and custom source dialogs. */
import * as React from "react";
import { Alert } from "@heroui/react";
import { apiIds, apiNames } from "./endpoints";
import { priceBadge } from "./pricing";
import { field, multiple, muted, parseMultiple, tab, useWords, type Api } from "./common";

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

/** A multiple of the list price. Left empty it follows the supplier. */
export function Discount({
  label,
  value,
  fallback,
  set,
  badge,
}: {
  label: string;
  value: string;
  fallback: number;
  set: (text: string) => void;
  badge?: boolean;
}) {
  const w = useWords();
  const ppm = parseMultiple(value);
  return (
    <span className="flex shrink-0 flex-wrap items-center gap-1.5 text-sm text-slate-600">
      {badge ? w("折扣", "Discount") : "×"}
      <input
        className={field + " w-24 tabular-nums"}
        inputMode="decimal"
        aria-label={label}
        aria-invalid={(badge || !!value) && !ppm}
        placeholder={multiple(fallback)}
        value={value}
        onChange={(e) => set(e.target.value.trim())}
      />
      {badge && ppm ? <span className="text-xs tabular-nums">{priceBadge(ppm, w)}</span> : null}
    </span>
  );
}

/** Marks a model that does not follow its supplier. */
export function Own({ ppm }: { ppm: number }) {
  const w = useWords();
  return (
    <span className="ml-1.5 inline-block whitespace-nowrap rounded-md bg-sky-100 px-1.5 text-xs font-medium leading-5 tabular-nums text-sky-800">
      {w("单独", "Own")} × {multiple(ppm)}
    </span>
  );
}
export function BadDiscount() {
  const w = useWords();
  return (
    <Alert status="warning">
      {w("请输入 0.000001 到 100，最多六位小数。", "Enter 0.000001 to 100, up to six decimals.")}
    </Alert>
  );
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
