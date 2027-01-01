"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ArrowLeft } from "lucide-react";
import { CopyableCodeField } from "@/components/common/copyable-code-field";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AGENT_DISPLAY_NAMES } from "@/lib/agent-detection";
import { ApiError, getMyUsageConversation } from "@/lib/api";
import { useCachedResource } from "@/lib/cached-resource";
import { shareDisplayName } from "@/lib/share-display-name";
import type { AccountUsagePeriod, UsageConversation, UsageConversationDetail, UsageRequest } from "@/lib/types";
import { parseUsdMicros } from "@/lib/usd-micros";
import { compactTokens, formatNumber } from "@/lib/utils";
import { AccountInlineLoading, AccountSectionError } from "./account-section";
import { conversationTime, conversationTitle, rankUsage, UsageSortHeading, type UsageSort } from "./account-usage-conversations";
import {
  USAGE_PERIODS, UsageChips, UsageTokenMixBar, UsageWaitBar, formatUsageValue, modelName, usageDuration, type Translate,
} from "./account-usage-shared";

export function costFact(row: UsageConversation, t: Translate, locale: string) {
  if (row.id === "none" || row.unpriced) return "";
  const values = [row.cacheReadUsdMicros, row.outputUsdMicros, row.cacheWriteUsdMicros, row.inputUsdMicros]
    .map((n) => parseUsdMicros(n) ?? 0n);
  const largest = values.reduce((a, b) => a > b ? a : b);
  if (!largest || values.indexOf(largest) !== values.lastIndexOf(largest)) return "";
  if (values[0] === largest) return t("account.usage.factRead", { n: compactTokens(row.averageContext, locale) });
  return t(values[1] === largest ? "account.usage.factOutput" : "account.usage.factInput");
}

export function requestReasons(r: UsageRequest, t: Translate, locale: string) {
  const messages: string[] = [];
  if (r.statusCode >= 400) messages.push(t("account.usage.failure", { status: r.statusCode }));
  if (r.latencyMs >= 30000 && r.firstTokenMs != null) {
    const output = r.latencyMs - r.firstTokenMs;
    messages.push(r.firstTokenMs >= output
      ? t("account.usage.longFirst", { time: usageDuration(r.firstTokenMs, locale, true) })
      : t("account.usage.longOutput", { n: formatNumber(r.outputTokens, locale), time: usageDuration(output, locale, true) }));
  }
  if (r.cacheMiss) {
    const { extraUsdMicros, gapSeconds, changedShare } = r.cacheMiss;
    const value = formatUsageValue(extraUsdMicros);
    messages.push([
      t("account.usage.requestMiss") + (value ? t("account.usage.extra", { value }) : ""),
      t("account.usage.gap", { time: usageDuration(gapSeconds * 1000, locale) }),
      changedShare && t("account.usage.changedSource"),
    ].filter(Boolean).join(" · "));
  }
  return messages;
}

export function ConversationDetail({ detail, period, locale, t }: {
  detail: UsageConversationDetail; period: AccountUsagePeriod; locale: string; t: Translate;
}) {
  const [sort, change] = React.useState<UsageSort>("cost");
  const row = detail.summary;
  const id = row.id.startsWith("s:") && !row.id.startsWith("s:~") ? row.id.slice(2) : "";
  const recoverable = row.tool === AGENT_DISPLAY_NAMES.codex || row.tool === AGENT_DISPLAY_NAMES["claude-code"];
  const fact = costFact(row, t, locale);
  const date = new Intl.DateTimeFormat(locale, {
    month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
  });
  return (
    <>
      <section className="grid min-w-0 gap-3 rounded-xl border border-border bg-card p-4">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h2 className="min-w-0 text-base font-semibold [overflow-wrap:anywhere]">{conversationTitle(row, t)}</h2>
          <span className="whitespace-nowrap text-xs text-slate-600">{t(`account.usage.period.${period}`)}</span>
        </div>
        <span className="text-xs text-slate-600">{conversationTime(row, locale)}</span>
        {id && <CopyableCodeField label={t("account.usage.id")} value={id} copyLabel={t("common.copy")} copiedLabel={t("common.copySuccess")} />}
        {id && recoverable && <p className="text-xs text-slate-600">{t("account.usage.recover")}</p>}
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 text-sm tabular-nums">
          <strong className="whitespace-nowrap text-xl font-semibold">
            {formatUsageValue(row.usdMicros, row.unpriced) ?? (row.totalTokens ? t("account.usage.noPrice") : "—")}
          </strong>
          <span className="whitespace-nowrap">{t("account.usage.requestCount", { n: formatNumber(row.requests, locale) })}</span>
          <span className="whitespace-nowrap" title={formatNumber(row.totalTokens, locale)}>{compactTokens(row.totalTokens, locale)} {t("account.usage.tokens")}</span>
          <span className="whitespace-nowrap">{t("account.usage.wait")} {row.wait.totalMs > 0 ? usageDuration(row.wait.totalMs, locale) : "—"}</span>
          {row.failed > 0 && <span className="whitespace-nowrap text-rose-700">{t("account.usage.failedCount", { n: formatNumber(row.failed, locale) })}</span>}
        </div>
        {row.totalTokens > 0 && <p className="text-xs text-slate-600">{t("account.usage.listPrice")}</p>}
      </section>
      <UsageTokenMixBar totals={row} t={t} />
      <UsageWaitBar wait={row.wait} t={t} locale={locale} />
      {fact && <p className="text-sm font-medium text-slate-800">{fact}</p>}
      <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-requests">
        <UsageSortHeading detail title={t("account.usage.requestList")} count={detail.total} sort={sort} change={change} t={t} />
        <ul className="min-w-0 divide-y divide-slate-200 rounded-xl border border-slate-300 bg-white text-sm">
          {rankUsage(detail.items, sort).map((r, index) => {
            const reasons = requestReasons(r, t, locale);
            return (
              <li key={index} className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 px-4 py-2.5">
                <span className="min-w-0 break-words font-medium [overflow-wrap:anywhere]">{modelName(r.model, t)}</span>
                <span className="whitespace-nowrap text-right font-semibold tabular-nums">
                  {formatUsageValue(r.usdMicros) ?? (r.inputTokens || r.outputTokens || r.cacheReadTokens || r.cacheCreationTokens ? t("account.usage.noPrice") : "—")}
                </span>
                <span className="flex min-w-0 flex-wrap gap-x-3 text-xs text-slate-600">
                  <span className="whitespace-nowrap tabular-nums">{date.format(r.atMs)}</span>
                  <span className="min-w-0 [overflow-wrap:anywhere]">{shareDisplayName(r.source, r.source.shareId)}</span>
                </span>
                <span className="whitespace-nowrap text-right text-xs tabular-nums text-slate-600">{r.latencyMs > 0 ? usageDuration(r.latencyMs, locale) : "—"}</span>
                {!!reasons.length && <span className="col-span-2 text-xs leading-5 text-amber-800">{reasons.join(" · ")}</span>}
              </li>
            );
          })}
        </ul>
        {detail.total > 100 && <p className="text-xs text-slate-600">{t("account.usage.limit", { n: formatNumber(detail.total, locale) })}</p>}
      </section>
    </>
  );
}

export function UsageDetailPage({ actor, id, period, setPeriod, close, back }: {
  actor: string; id: string; period: AccountUsagePeriod; setPeriod: (p: AccountUsagePeriod) => void;
  close: () => void; back: React.Ref<HTMLButtonElement>;
}) {
  const { locale, t } = useLocaleText();
  const key = actor ? `usage:detail:${actor}:${period}:${id}` : null;
  const { data, error, refresh } = useCachedResource(key, () => getMyUsageConversation(period, id));
  return (
    <div className="grid min-w-0 gap-6">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <Button ref={back} size="sm" variant="outline" className="h-9" onPress={close}>
          <ArrowLeft className="size-4" aria-hidden /> {t("account.usage.back")}
        </Button>
        <UsageChips options={USAGE_PERIODS} value={period} onChange={setPeriod}
          label={t("account.usage.periodLabel")} text={(item) => t(`account.usage.period.${item}`)} />
      </div>
      {error instanceof ApiError && error.status === 404 ? (
        <p role="status" className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          {t("account.usage.missing")}
        </p>
      ) : error ? <AccountSectionError message={t("account.usage.detailError")} onRetry={() => void refresh()} />
        : data ? <ConversationDetail key={key} detail={data} period={period} locale={locale} t={t} />
        : <AccountInlineLoading label={t("account.usage.loading")} />}
    </div>
  );
}
