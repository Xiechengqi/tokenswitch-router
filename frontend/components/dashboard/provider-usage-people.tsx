"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { historyRow } from "@/components/market/token/order-table";
import { shareLimitsHref } from "@/lib/dashboard-nav";
import { shareDisplayName } from "@/lib/share-display-name";
import type { ProviderFailureReason, ProviderUsagePerson, ProviderUsageResponse } from "@/lib/types";
import { parseUsdMicros } from "@/lib/usd-micros";
import { formatDateTime, formatNumber } from "@/lib/utils";
import { rankUsage, remainingUsage } from "./account-usage-conversations";
import {
  UsageBars, UsageChips, UsageModelTable, UsageRow, UsageTable, bucketLabel,
  formatUsageValue, providerAmount, usageHeading, type Translate,
} from "./account-usage-shared";

type Sort = "cost" | "failed" | "recent";
type DetailProps = { person: ProviderUsagePerson; hourly: boolean; t: Translate };

function name(person: ProviderUsagePerson, t: Translate) {
  switch (person.kind) {
    case "owner": return t("account.providerUsage.owner", { email: person.email });
    case "tokenMarket": return t("account.providerUsage.tokenMarket");
    case "unnamed": return t("account.providerUsage.unnamed");
    default: return person.email;
  }
}

function shareSummary(person: ProviderUsagePerson, locale: string, t: Translate) {
  const first = person.shares[0];
  if (!first) return "";
  const name = shareDisplayName(first, first.shareId);
  const total = person.shares.length + person.sharesRest;
  if (total === 1) return name;
  const more = total - 1;
  return t(more === 1 ? "account.providerUsage.oneMoreShare" : "account.providerUsage.more", {
    name, n: formatNumber(locale === "zh-CN" ? total : more, locale),
  });
}

function reasons(person: ProviderUsagePerson, t: Translate) {
  return (Object.keys(person.failureReasons) as ProviderFailureReason[])
    .map((key) => ({ label: t(`account.providerUsage.reason.${key}`), count: person.failureReasons[key] ?? 0 }))
    .filter((r) => r.count > 0)
    .sort((a, b) => b.count - a.count);
}

function failureSummary(person: ProviderUsagePerson, locale: string, t: Translate) {
  const [top, second] = reasons(person, t);
  if (!top) return "";
  const n = formatNumber(person.failedRequests, locale);
  if (second) {
    return t("account.providerUsage.mainFailure", { n, reason: top.label, count: formatNumber(top.count, locale) });
  }
  return t(person.failedRequests === 1 ? "account.providerUsage.oneFailure" : "account.providerUsage.sameReason",
    { n, reason: top.label });
}

function PersonTrend({ person, hourly, t }: DetailProps) {
  const money = person.usdMicros != null && !person.unpriced;
  const bars = person.daily.map((row) => {
    const label = bucketLabel(row.date, hourly);
    const sum = money ? parseUsdMicros(row.usdMicros) ?? 0n : BigInt(row.totalTokens);
    const value = money ? formatUsageValue(sum.toString()) : formatNumber(row.totalTokens) + " " + t("account.usage.tokens");
    return { label, sum, values: [sum], detail: label + " · " + value };
  });
  return (
    <>
      <h4 className={usageHeading}>
        {t(hourly ? "account.usage.hourly" : "account.consumerUsage.trend")} · {t(money ? "account.usage.value" : "account.usage.tokens")}
      </h4>
      <UsageBars bars={bars} money={money} compact t={t} />
    </>
  );
}

export function ProviderPersonDetail({ person, hourly, t }: DetailProps) {
  const canAdjust = person.kind !== "unnamed" && person.kind !== "tokenMarket";
  return (
    <div className="grid min-w-0 gap-2 border-t border-slate-200 px-3 py-3 text-xs sm:px-4">
      {person.totalTokens > 0 && <PersonTrend person={person} hourly={hourly} t={t} />}
      <UsageTable label={t("account.providerUsage.byShare")} t={t}>
        {person.shares.map((share) => (
          <UsageRow key={share.shareId} row={share} t={t} label={(
            <span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 @2xl:flex-nowrap">
              <span className="min-w-0">{shareDisplayName(share, share.shareId)}</span>
              {share.failedRequests > 0 && <span className="text-rose-700 @2xl:shrink-0">
                {t("account.usage.failedCount", { n: formatNumber(share.failedRequests) })}
              </span>}
              {canAdjust && <a href={shareLimitsHref(share.shareId)}
                className="inline-flex h-9 items-center rounded text-primary hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring @2xl:-my-2 @2xl:shrink-0">
                {t("account.providerUsage.adjust")}
              </a>}
            </span>
          )} />
        ))}
      </UsageTable>
      {person.sharesRest > 0 && <p className="text-slate-600">{t("account.providerUsage.moreShares", { n: person.sharesRest })}</p>}
      {person.models.length > 0 && <>
        <h4 className={usageHeading}>{t("account.usage.models")}</h4>
        <UsageModelTable models={person.models} total={person} t={t} />
        {person.modelsRest > 0 && <p className="text-slate-600">{t("account.providerUsage.moreModels", { n: person.modelsRest })}</p>}
      </>}
      {person.failedRequests > 0 && <>
        <h4 className={usageHeading}>{t("account.providerUsage.failed")}</h4>
        <p className="leading-5 tabular-nums text-slate-700">
          {reasons(person, t).map(({ label, count }) => label + " " + formatNumber(count)).join(" · ")}
        </p>
      </>}
      {person.cancelledRequests > 0 && <p className="text-slate-600">
        {t("account.providerUsage.cancelled", { n: formatNumber(person.cancelledRequests) })}
      </p>}
    </div>
  );
}

function PersonRow({ person, usage, locale, t }: {
  person: ProviderUsagePerson; usage: ProviderUsageResponse; locale: string; t: Translate;
}) {
  const [open, setOpen] = React.useState(false);
  const Arrow = open ? ChevronDown : ChevronRight;
  const shares = shareSummary(person, locale, t);
  const failure = failureSummary(person, locale, t);
  return (
    <li className="min-w-0">
      <button type="button" className={historyRow + " items-center rounded-lg"} aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="flex min-w-0 items-center gap-1.5 font-medium text-slate-900">
          <Arrow aria-hidden className="size-3.5 shrink-0 text-slate-500" />
          <span className="min-w-0 [overflow-wrap:anywhere]">{name(person, t)}</span>
        </span>
        <span className="flex flex-col items-end gap-x-4 text-right tabular-nums md:flex-row md:items-center">
          <span className="text-xs text-slate-600">{t("account.usage.requestCount", { n: formatNumber(person.requests, locale) })}</span>
          <span className="font-semibold">{providerAmount(person, usage, t)}</span>
        </span>
        <span className="col-span-2 flex min-w-0 flex-wrap gap-x-3 gap-y-1 text-xs leading-5 text-slate-600">
          <span>{formatDateTime(person.lastMs, locale)}</span>
          {shares && <span className="min-w-0 [overflow-wrap:anywhere]">{shares}</span>}
          {failure && <span className="basis-full text-rose-700 md:basis-auto">{failure}</span>}
        </span>
      </button>
      {open && <ProviderPersonDetail person={person} hourly={usage.bucketGranularity === "hour" || usage.period === "24h"} t={t} />}
    </li>
  );
}

export function ProviderUsagePeople({ usage, locale, t }: { usage: ProviderUsageResponse; locale: string; t: Translate }) {
  const [sort, setSort] = React.useState<Sort>("cost");
  const [limit, setLimit] = React.useState(10);
  const { people, peopleRest } = usage;
  if (!people?.length || !peopleRest || (!usage.totalTokens && !usage.failedRequests)) return null;
  const ranked = rankUsage(people, sort);
  const visible = ranked.slice(0, limit);
  const rest = remainingUsage(people, visible, peopleRest);
  const amount = formatUsageValue(rest.usdMicros, rest.unpriced);
  return (
    <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-people">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h3 className={usageHeading} id="usage-people">
          {t("account.providerUsage.people")}
          <span className="ml-1.5 tabular-nums text-slate-400">{formatNumber(usage.peopleTotal, locale)}</span>
        </h3>
        <UsageChips<Sort> options={["cost", "failed", "recent"]} value={sort} label={t("account.usage.sort")}
          onChange={(next) => { setSort(next); setLimit(10); }}
          text={(key) => key === "recent" ? t("account.usage.sort.recent") : t(`account.providerUsage.sort.${key}`)} />
      </div>
      <ul className="min-w-0 divide-y divide-slate-200 rounded-xl border border-slate-300 bg-white text-sm">
        {visible.map((person) => <PersonRow key={person.email} person={person} usage={usage} locale={locale} t={t} />)}
      </ul>
      {rest.count > 0 && <div className="flex flex-wrap items-center gap-2 text-xs text-slate-600">
        {limit < ranked.length && <Button size="sm" variant="outline" className="h-9" onPress={() => setLimit(limit + 20)}>
          {t("account.usage.more")}
        </Button>}
        <span>{t(amount ? "account.providerUsage.rest" : "account.providerUsage.restWithoutPrice", {
          n: formatNumber(rest.count, locale),
          value: amount ?? t(rest.unpriced ? "account.providerUsage.noPrice" : "account.providerUsage.empty"),
        })}</span>
      </div>}
    </section>
  );
}
