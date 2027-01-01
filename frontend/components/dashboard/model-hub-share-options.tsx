"use client";

// Searchable checklist of the Shares one rule may use. Every tick edits the
// draft at once, so several Shares can be chosen in a row.
import * as React from "react";
import { Check, Search, X } from "lucide-react";
import { MarketProviderLogos } from "@/components/dashboard/share-market/market-share-identity";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { MAX_MODEL_ROUTE_TARGETS } from "@/lib/model-routing";
import { fixedAnswerModel, myQuotaMeter, quotaMeters, routingShareDetails, shareDisplayName, type RouteTargetView } from "@/lib/model-routing-view";
import type { ModelRoutingApp } from "@/lib/types";
import { cn } from "@/lib/utils";
import { cooldownText } from "./share-gateway-cooldown";
import { targetReason, type QueueAction } from "./model-hub-share-queue";
import { RoutingShareLine } from "./model-hub-share-summary";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
const RANK = { ready: 0, cooling: 1, exhausted: 2, offline: 3, unavailable: 4 } as const;

/** Prepare the visible accounts once, so typing doesn't rebuild the account views. */
export function buildShareOptionSearch(options: RouteTargetView[], app: ModelRoutingApp, locale: AppLocale, t: T) {
  const rows = options.map(option => {
    const { capability, provider, account } = routingShareDetails(option.share, app, locale, t);
    const text = [option.shareId, option.share?.subdomain, option.share?.shareName, provider, account]
      .filter(Boolean).join(" ").toLocaleLowerCase();
    return { option, capability, provider, account, text };
  }).sort((a, b) => RANK[a.option.state] - RANK[b.option.state]);
  return (query: string) => {
    const needle = query.trim().toLocaleLowerCase();
    return rows.filter(row => row.text.includes(needle));
  };
}

export function ModelHubOption({ checked, children, ...props }: React.ComponentProps<"button"> & { checked: boolean }) {
  return <button type="button" role="checkbox" aria-checked={checked} {...props}
    className="grid min-h-12 w-full grid-cols-[1.125rem_1rem_minmax(0,1fr)_auto] items-center gap-2.5 rounded-lg bg-white px-2 py-1.5 text-left transition-colors duration-150 hover:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:bg-slate-50 motion-reduce:transition-none">
    <span aria-hidden className={cn("grid size-[1.125rem] place-items-center rounded border", checked ? "border-sky-400 bg-sky-100 text-sky-800" : "border-slate-400 bg-white")}>
      {checked ? <Check className="size-3" /> : null}
    </span>
    {children}
  </button>;
}

export function ModelHubShareOptions({ options, selected, app, model, disabled = false, keepLast = false, onAction, locale, t }: {
  /** Every Share that serves this API, with its live state for this rule. */
  options: RouteTargetView[];
  selected: string[];
  app: ModelRoutingApp; model: string; disabled?: boolean; keepLast?: boolean;
  onAction: (action: QueueAction) => boolean;
  locale: AppLocale; t: T;
}) {
  const [query, setQuery] = React.useState("");
  const search = React.useMemo(() => buildShareOptionSearch(options, app, locale, t), [options, app, locale, t]);
  const shown = search(query);
  const full = selected.length >= MAX_MODEL_ROUTE_TARGETS;
  const lastOne = keepLast && selected.length === 1;
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <label className="flex h-11 shrink-0 items-center gap-2 border-b border-slate-200 px-3 text-slate-400 focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring">
        <Search className="size-4 shrink-0" aria-hidden />
        {/* 16px on phones: anything smaller makes iOS zoom the page. */}
        <input value={query} onChange={event => setQuery(event.target.value)} aria-label={t("gateway.queue.search")} placeholder={t("gateway.queue.search")}
          autoComplete="off" className="min-w-0 flex-1 bg-transparent text-base text-slate-900 outline-none sm:text-[13px]" />
        {query ? <button type="button" onClick={() => setQuery("")} aria-label={t("gateway.queue.clearSearch")}
          className="inline-flex size-7 items-center justify-center rounded-md text-slate-500 hover:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
          <X className="size-3.5" aria-hidden />
        </button> : null}
      </label>
      <div role="group" aria-label={t("gateway.queue.addTitle")} className="min-h-0 flex-1 overflow-y-auto p-1.5">
        {shown.map(({ option, capability, provider, account }) => {
          const on = selected.includes(option.shareId);
          const daily = myQuotaMeter(option.share?.myQuota);
          const [meter] = quotaMeters(capability?.quota, locale).sort((a, b) => a.remaining - b.remaining);
          const fixed = fixedAnswerModel(option.share, app, model);
          const name = shareDisplayName(option.share, option.shareId);
          const locked = disabled || (on ? lastOne : full);
          const title = [on && lastOne && t("gateway.queue.keepOne"), account].filter(Boolean).join("\n");
          return (
            <ModelHubOption key={option.shareId} checked={on} disabled={locked} title={title || undefined}
              onClick={() => onAction({ kind: on ? "remove_targets" : "append_targets", shareIds: [option.shareId] })}>
              {option.share ? <MarketProviderLogos source={option.share} size={16} /> : <span />}
              <span className="grid min-w-0">
                <span className="truncate font-mono text-[13px] font-medium text-slate-900">{name}</span>
                <RoutingShareLine account={account} details={provider}
                  fixed={fixed && t("gateway.queue.fixedModel", { model: fixed })} warn={model !== "*"} />
              </span>
              <span className={cn("min-w-0 max-w-32 whitespace-normal text-right text-xs tabular-nums [overflow-wrap:anywhere]", option.state === "cooling" || option.state === "exhausted" ? "text-amber-700" : "text-slate-500")}>
                {option.state === "cooling" ? cooldownText(option.cooldown!, t, locale) : option.state !== "ready" ? targetReason(option, t, locale)
                  : daily ? t("gateway.quota.left", { amount: daily.amount, limit: daily.limit })
                    : meter ? `${meter.label} ${t("gateway.queue.left", { percent: meter.remaining })}` : ""}
              </span>
            </ModelHubOption>
          );
        })}
        {!shown.length ? <p className="px-3 py-6 text-center text-xs text-slate-500">{t(options.length ? "modelHub.noSearchResults" : "modelHub.noEligibleShares")}</p> : null}
      </div>
    </div>
  );
}
