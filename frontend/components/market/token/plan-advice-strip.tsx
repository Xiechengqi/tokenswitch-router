"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import { modelName, useData, useWords } from "./common";
import { adviceHidden, adviceHref, adviceText, hideAdvice, type PlanAdvice } from "./plan-advice";

/** A cheaper daily-quota Share for the buyer's own usage. Silent without one. */
export function PlanAdviceStrip({ version }: { version: number }) {
  const w = useWords();
  const advice = useData<{ advice: PlanAdvice | null }>("me/plan-advice", version).data?.advice;
  const [hidden, hide] = React.useState("");
  if (!advice || hidden === advice.family || adviceHidden(window.localStorage, advice.family, Date.now())) return null;
  const text = adviceText(w, { ...advice, uncoveredModels: advice.uncoveredModels.map(modelName) });
  return (
    <section aria-label={text.title} className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-2 rounded-xl border border-slate-300 bg-white p-3 text-sm text-slate-700">
      <div className="min-w-0 grow basis-56 leading-5 tabular-nums wrap-anywhere">
        <p className="font-semibold text-slate-900">{text.title}</p>
        <p className="text-xs leading-5 text-slate-600">{text.body}</p>
      </div>
      <div className="flex flex-wrap items-center gap-1">
        <a
          href={adviceHref(advice.offerId, advice.dailyUsd)}
          className="inline-flex h-9 items-center rounded-lg border border-slate-300 bg-white px-3 text-sm font-medium text-slate-900 transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          {w("看这份包月", "View subscription")}
        </a>
        <Button
          size="sm"
          variant="ghost"
          className="h-9"
          onPress={() => {
            hideAdvice(window.localStorage, advice.family, Date.now());
            hide(advice.family);
          }}
        >
          {w("不用", "Not now")}
        </Button>
      </div>
    </section>
  );
}
