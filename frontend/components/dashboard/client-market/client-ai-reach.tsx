"use client";

import { Alert } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AI_SERVICES, aiResult, type ClientAiReach } from "@/lib/client-ai-reach";
import { cn, formatDateTime } from "@/lib/utils";

export function ClientAiReachStatus({ reach, mode = "card" }: {
  reach?: ClientAiReach;
  mode?: "card" | "detail" | "checkout" | "checklist" | "seller";
}) {
  const { locale, t } = useLocaleText();
  const detail = mode === "detail";
  const rows = AI_SERVICES.map(({ key, name }) => ({ name, ...aiResult(reach, key) }))
    .filter(row => detail || mode === "checklist" || row.state !== "unknown");
  const blocked = rows.filter(row => row.state === "blocked").map(row => row.name);
  if (mode === "checkout") {
    return blocked.length ? <Alert status="warning">{t("clientMarket.ai.checkout", { services: blocked.join(" / ") })}</Alert> : null;
  }
  if (!rows.length) return null;
  return (
    <div className="grid min-w-0 gap-1 text-xs leading-5">
      <div className={detail ? "grid gap-1" : "flex min-w-0 flex-wrap gap-x-1.5"}>
        {rows.map(({ name, state, checkedAt }, index) => (
          <div key={name} className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-2">
            <span className={cn("font-medium", state === "blocked" ? "text-amber-800" : state === "ok" ? "text-emerald-800" : "text-slate-600")}>
              {!detail && index > 0 && <span className="mr-1.5 text-slate-500" aria-hidden>·</span>}
              {t(`clientMarket.ai.${state}`, { service: name })}
            </span>
            {detail && checkedAt != null && (
              <span className="text-slate-600">{t("clientMarket.ai.checked", { time: formatDateTime(checkedAt * 1000, locale) })}</span>
            )}
          </div>
        ))}
      </div>
      {detail && <p className="text-slate-600">{t("clientMarket.ai.note")}</p>}
      {(mode === "checklist" || mode === "seller") && blocked.length > 0 && <p className="text-amber-800">{t("clientMarket.ai.seller")}</p>}
    </div>
  );
}
