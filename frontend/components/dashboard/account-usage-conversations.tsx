"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { historyRow } from "@/components/market/token/order-table";
import { AccountInlineLoading, AccountSectionError } from "./account-section";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getMyUsageConversations } from "@/lib/api";
import { useCachedResource } from "@/lib/cached-resource";
import { shareDisplayName } from "@/lib/share-display-name";
import type { AccountUsagePeriod, AccountUsageResponse, ProviderUsagePerson, UsageConversation, UsageConversationList, UsageRequest, UsageValue } from "@/lib/types";
import { parseUsdMicros } from "@/lib/usd-micros";
import { compactTokens, formatNumber } from "@/lib/utils";
import {
  CacheMissText, UsageChips, formatUsageValue, modelName, percent, usageDuration, usageHeading, type Translate,
} from "./account-usage-shared";

export type UsageSort = "cost" | "recent" | "slow";
type Ranked = UsageConversation | UsageRequest | ProviderUsagePerson;

export function rankUsage<T extends Ranked>(items: T[], sort: UsageSort | "failed") {
  const time = (r: Ranked) => "lastMs" in r ? r.lastMs : r.atMs;
  const key = (r: Ranked) => sort === "cost" ? parseUsdMicros(r.usdMicros) ?? -1n
    : sort === "recent" ? time(r) : "failedRequests" in r ? r.failedRequests : "wait" in r ? r.wait.totalMs : r.latencyMs;
  return items.filter(r => sort !== "slow" || key(r) > 0).sort((a, b) => {
    const left = key(a);
    const right = key(b);
    return left === right ? time(b) - time(a) : left > right ? -1 : 1;
  }).slice(0, 100);
}

export function remainingUsage<T extends UsageValue & { totalTokens: number }>(items: T[], visible: T[], rest: UsageValue & { count: number }) {
  const shown = new Set(visible);
  let sum = parseUsdMicros(rest.usdMicros);
  let unpriced = !!rest.unpriced;
  for (const row of items) {
    if (shown.has(row)) continue;
    const amount = parseUsdMicros(row.usdMicros);
    if (amount != null) sum = (sum ?? 0n) + amount;
    if (row.unpriced || (amount == null && row.totalTokens)) unpriced = true;
  }
  return { count: rest.count + items.length - visible.length, usdMicros: sum?.toString(), unpriced };
}

export function conversationTitle(row: UsageConversation, t: Translate) {
  if (row.id === "none") return t("account.usage.unassigned");
  if (row.tool) return row.tool;
  const model = modelName(row.models[0], t);
  return row.modelCount > 1 ? t("account.usage.multiple", { model, n: row.modelCount, more: row.modelCount - 1 }) : model;
}

export function conversationTime(row: UsageConversation, locale: string) {
  return new Intl.DateTimeFormat(locale, {
    month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  }).formatRange(row.firstMs, row.lastMs);
}

export function UsageSortHeading({ title, count, sort, change, t, detail }: {
  title: string; count: number; sort: UsageSort; change: (sort: UsageSort) => void; t: Translate; detail?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
      <h3 className={usageHeading} id={detail ? "usage-requests" : "usage-conversations"}>
        {title}{count > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{formatNumber(count)}</span>}
      </h3>
      <UsageChips<UsageSort> options={detail ? ["cost", "slow", "recent"] : ["cost", "recent", "slow"]}
        value={sort} onChange={change} text={(item) => t(`account.usage.sort.${item}`)} label={t("account.usage.sort")} />
    </div>
  );
}

export function ConversationList({ list, usage, locale, t, select }: {
  list: UsageConversationList; usage: AccountUsageResponse; locale: string; t: Translate; select: (id: string) => void;
}) {
  const [sort, change] = React.useState<UsageSort>("cost");
  const [limit, setLimit] = React.useState(10);
  const ranked = rankUsage(list.items, sort);
  const visible = ranked.slice(0, limit);
  const rest = remainingUsage(list.items, visible, list.rest);
  const market = usage.tokenMarket;
  const grand = parseUsdMicros(usage.usdMicros);
  const value = (r: UsageValue) => formatUsageValue(r.usdMicros, r.unpriced) ?? t("account.usage.noPrice");
  if (!list.total && !market?.totalTokens) return null;
  return (
    <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-conversations">
      <UsageSortHeading title={t("account.usage.conversations")} count={list.total} sort={sort} t={t}
        change={(next) => { change(next); setLimit(10); }} />
      {!!visible.length && (
        <ul className="min-w-0 divide-y divide-slate-200 rounded-xl border border-slate-300 bg-white text-sm">
          {visible.map((row) => {
            const amount = parseUsdMicros(row.usdMicros);
            const source = row.shares[0];
            const requests = t("account.usage.requestCount", { n: formatNumber(row.requests, locale) });
            const duration = row.wait.totalMs > 0 ? usageDuration(row.wait.totalMs, locale) : "—";
            return (
              <li key={row.id}>
                <button type="button" id={"usage-conversation-" + row.id} className={historyRow + " rounded-lg md:items-center"}
                  onClick={() => select(row.id)}>
                  <span className="min-w-0 truncate font-medium text-slate-900">{conversationTitle(row, t)}</span>
                  <span className="flex items-center justify-end gap-4 tabular-nums">
                    <span className="hidden whitespace-nowrap text-slate-600 md:inline">{requests}</span>
                    <span className="hidden whitespace-nowrap text-slate-600 md:inline">{duration}</span>
                    <span className="whitespace-nowrap font-semibold">
                      {row.totalTokens ? value(row) : "—"}
                      {grand != null && grand > 0n && amount != null && (
                        <span className="ml-1 text-xs font-normal text-slate-600">({Math.round(percent(amount, grand))}%)</span>
                      )}
                    </span>
                  </span>
                  <span className="col-span-2 flex min-w-0 flex-wrap gap-x-3 gap-y-1 text-xs leading-5 text-slate-600">
                    <span>{conversationTime(row, locale)}</span>
                    {source && <span className="min-w-0 [overflow-wrap:anywhere]">{shareDisplayName(source, source.shareId)}
                      {row.shareCount > 1 && t("account.usage.moreSources", { n: row.shareCount - 1 })}</span>}
                    {row.requests > 0 && <span className="whitespace-nowrap">{t("account.usage.average", { n: compactTokens(row.averageContext, locale) })}</span>}
                    <span className="whitespace-nowrap tabular-nums md:hidden">
                      {requests} · {duration}
                    </span>
                    {row.failed > 0 && <span className="whitespace-nowrap text-rose-700">{t("account.usage.failedCount", { n: formatNumber(row.failed) })}</span>}
                    {!!row.cacheMiss?.count && <span className="md:ml-auto"><CacheMissText miss={row.cacheMiss} t={t} /></span>}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <div className="flex flex-wrap items-center gap-2 text-xs text-slate-600">
        {limit < ranked.length && <Button size="sm" variant="outline" className="h-9" onPress={() => setLimit(limit + 20)}>
          {t("account.usage.more")}
        </Button>}
        {rest.count > 0 && <span>{t("account.usage.rest", { n: formatNumber(rest.count, locale), value: value(rest) })}</span>}
        {!!market?.totalTokens && <a className="font-medium text-primary hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          href="/token-market/?view=usage">{t("account.usage.marketLink", { value: value(market) })}</a>}
      </div>
    </section>
  );
}

export function UsageConversations({ actor, period, usage, select }: {
  actor: string; period: AccountUsagePeriod; usage: AccountUsageResponse; select: (id: string) => void;
}) {
  const { t, locale } = useLocaleText();
  const list = useCachedResource(actor ? `usage:conversations:${actor}:${period}` : null, () => getMyUsageConversations(period));
  if (list.error && !list.refreshing) return <AccountSectionError message={t("account.usage.listError")} onRetry={() => void list.refresh()} />;
  if (!list.data) return <AccountInlineLoading />;
  return <ConversationList key={period} list={list.data} locale={locale} t={t} usage={usage} select={select} />;
}
