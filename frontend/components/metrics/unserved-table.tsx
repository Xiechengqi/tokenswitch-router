import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { LlmUnservedResponse } from "@/lib/types";
import { formatDateTime, formatNumber } from "@/lib/utils";
import { SimpleTable } from "./simple-table";

const reasons = [
  "upstream_limit", "upstream_auth", "upstream_error", "service_error", "capacity",
  "timeout", "transport_error", "protocol_error", "feature_disabled", "client_moved",
  "price_missing", "quota_used", "policy_rejected", "client_error", "cancelled", "unknown",
] as const;

export function UnservedTable({ data, locale, t }: { data: LlmUnservedResponse } &
  Pick<ReturnType<typeof useLocaleText>, "locale" | "t">) {
  const items = data.items.slice(0, 20);
  return (
    <div className="grid min-w-0 grid-cols-1 gap-2">
      <p className="text-sm text-slate-600">{t("metrics.unserved.note")}</p>
      <div className="min-w-0 whitespace-nowrap tabular-nums">
        <SimpleTable
          empty={t("metrics.unserved.empty")}
          headers={[
            t("metrics.header.share"), t("metrics.refusals.model"), t("metrics.unserved.reason"),
            t("metrics.unserved.count"), t("metrics.unserved.countsAsFailure"), t("metrics.unserved.last"),
          ]}
          rows={items.map((item) => {
            const reason = reasons.find((key) => key === item.reason) ?? "unknown";
            return [
              item.share || "—", item.model && item.model !== "-" ? item.model : "—",
              t(`metrics.unserved.reason.${reason}`), formatNumber(item.requests, locale),
              t(item.countsAsFailure ? "metrics.unserved.yes" : "metrics.unserved.no"),
              formatDateTime(item.lastAt * 1000, locale),
            ];
          })}
        />
      </div>
      {data.totalGroups > items.length ? (
        <p className="text-sm text-slate-600">
          {t("metrics.unserved.limit", { total: formatNumber(data.totalGroups, locale), shown: items.length })}
        </p>
      ) : null}
    </div>
  );
}
