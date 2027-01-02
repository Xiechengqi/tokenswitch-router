import type { useLocaleText } from "@/components/i18n/locale-provider";
import { supplyState } from "@/components/market/token/supply-state";
import type { LlmRefusalsResponse } from "@/lib/types";
import { formatDateTime, formatNumber } from "@/lib/utils";
import { SimpleTable } from "./simple-table";

const reasons = [
  "account_busy", "account_unavailable", "binding_filtered", "client_busy", "conflicting_receipt",
  "deadline", "grant_busy", "grant_exhausted", "grant_unavailable", "incomplete_response",
  "invalid_response_body", "invalid_stream", "missing_usage", "model_capacity", "model_throttled",
  "not_listed", "outcome_unknown", "probing", "rate_limited", "rejected", "share_busy",
  "stream_error", "supply_unreachable", "suspended_seller",
  "token_market_balance_busy", "token_market_balance_low", "token_market_excluded_sellers", "token_market_key_busy", "token_market_key_limit", "token_market_price_limit",
  "token_market_search_unavailable", "token_market_supplier_scope", "upstream_error", "upstream_timeout", "window_exhausted",
] as const;

export function RefusalsTable({ items, locale, t }: Pick<LlmRefusalsResponse, "items"> &
  Pick<ReturnType<typeof useLocaleText>, "locale" | "t">) {
  function reasonLabel(code: string) {
    const reason = reasons.find((key) => key === code);
    if (reason) return t(`metrics.refusals.reason.${reason}`);
    const { label } = supplyState((zh, en) => locale === "zh-CN" ? zh : en, code);
    return label === code ? t("metrics.refusals.other") : label;
  }

  return (
    <div className="grid min-w-0 grid-cols-1 gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2 text-sm text-slate-600">
        <p>{t("metrics.refusals.note")}</p>
        <a href="/token-market/?view=manage&tab=routes" className="ml-auto rounded-sm font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]">
          {t("metrics.refusals.routes")}
        </a>
      </div>
      <div className="min-w-0 whitespace-nowrap tabular-nums">
        <SimpleTable
          empty={t("metrics.refusals.empty")}
          headers={[
            t("metrics.refusals.model"), t("metrics.refusals.unavailable"), t("metrics.refusals.busy"),
            t("metrics.refusals.limited"), t("metrics.refusals.admitted"), t("metrics.refusals.reason"),
            t("metrics.refusals.last"),
          ]}
          rows={items.map((item) => [
            item.model, formatNumber(item.unavailable, locale), formatNumber(item.busy, locale),
            formatNumber(item.limited, locale), formatNumber(item.admitted, locale),
            reasonLabel(item.reason), formatDateTime(item.lastAtMs, locale),
          ])}
        />
      </div>
    </div>
  );
}
