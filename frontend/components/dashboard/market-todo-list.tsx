"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DAY, remaining } from "@/components/market/daily/model";
import { modelName } from "@/components/market/token/model-groups";
import { consequence, todoHref, type MarketTodos } from "@/lib/market-todos";
import { formatUnitsCentsUp, formatWalletUnits } from "@/lib/market-wallet-money";
import { cn } from "@/lib/utils";

const PREVIEW = 5;

export function MarketTodoList({ page: { total, items } }: { page: MarketTodos }) {
  const { t, locale } = useLocaleText();
  const [expanded, setExpanded] = React.useState(false);
  const now = Date.now();
  const title = React.useId();
  const words = (zh: string, en: string) => locale === "zh-CN" ? zh : en;
  return (
    <section aria-labelledby={title} className="border-b border-slate-200">
      <h3 id={title} className="px-3 pt-3 text-xs font-semibold uppercase tracking-wide text-amber-700">
        {t("notificationCenter.todo.title")}<span className="ml-1.5 tabular-nums text-amber-600">{total}</span>
      </h3>
      <ul className="divide-y divide-slate-200">
        {items.slice(0, expanded ? items.length : PREVIEW).map(item => {
          const { kind, deadlineMs, amountUnits } = item;
          const label = kind === "token_claim" ? modelName(item.label) : item.label;
          const market = item.market === "client" ? "Client" : item.market === "token" ? "Token" : "Share";
          const effect = t(`notificationCenter.todo.effect.${consequence[kind]}`);
          const left = deadlineMs == null ? null : deadlineMs - now;
          const detail = left == null ? effect : left <= 0 ? t("notificationCenter.todo.overdue", { effect })
            : t("notificationCenter.todo.due", { time: left < 60_000 ? t("notificationCenter.todo.lessMinute") : remaining(left, words), effect });
          const amount = !amountUnits ? null : kind === "daily_short" || kind === "lease_short"
            ? t("notificationCenter.todo.short", { amount: formatUnitsCentsUp(amountUnits, "$", locale) })
            : formatWalletUnits(amountUnits, "$", locale);
          return (
            <li key={`${kind}:${market}:${item.objectId}`}>
              <a href={todoHref(item)} className="block rounded-lg px-3 py-2 text-slate-900 hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                <div className="flex min-w-0 items-baseline gap-x-1 text-sm font-medium">
                  <span className={kind === "owner_sources" || kind === "owner_prices" ? "min-w-0 [overflow-wrap:anywhere]" : "shrink-0"}>{t(`notificationCenter.todo.action.${kind}`, { market, count: item.count ?? 1 })}</span>
                  {label && <span className="min-w-0 truncate" title={label}>· {label}</span>}
                </div>
                <div className={cn("mt-0.5 break-words text-xs leading-5 tabular-nums", left != null && left <= DAY ? "text-amber-800" : "text-slate-600")}>
                  {amount && <span>{amount} · </span>}{detail}
                </div>
              </a>
            </li>
          );
        })}
      </ul>
      {items.length > PREVIEW && (
        <div className="flex flex-wrap items-center justify-between gap-1 px-2 pb-1">
          <Button size="sm" variant="ghost" aria-expanded={expanded} className="h-9 text-xs focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onPress={() => setExpanded(!expanded)}>
            {expanded ? t("notificationCenter.todo.collapse") : t("notificationCenter.todo.more", { count: items.length - PREVIEW })}
          </Button>
          {expanded && total > items.length && <span className="text-xs text-slate-600">{t("notificationCenter.todo.first", { count: items.length, total })}</span>}
        </div>
      )}
    </section>
  );
}
