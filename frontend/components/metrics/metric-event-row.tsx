import type { useLocaleText } from "@/components/i18n/locale-provider";
import { retiredAlertLabel } from "@/lib/alerting";
import type { MetricEvent } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";

const eventStates = [
  "firing", "resolved", "escalated", "reopened", "acknowledged", "silenced", "reminder", "resumed", "unsilenced",
] as const;

export function MetricEventRow({ event, full, locale, t }: {
  event: MetricEvent;
  full: boolean;
} & Pick<ReturnType<typeof useLocaleText>, "locale" | "t">) {
  const { copy, details, severity } = event;
  const zh = locale.startsWith("zh");
  const title = (zh ? copy?.titleZh : copy?.titleEn) || event.message;
  const entity = details?.entityKind === "share" ? t("metrics.header.share")
    : details?.entityKind === "model" ? t("metrics.refusals.model") : null;
  const summary = (zh ? copy?.summaryZh : copy?.summaryEn)
    || (entity && typeof details?.entityId === "string" ? `${entity} ${details.entityId}` : null);
  const retired = retiredAlertLabel(event.kind, details?.reason);
  const state = eventStates.find((value) => value === (details?.transition ?? details?.status));
  const dot = severity === "critical" ? "bg-red-500" : severity === "warning" ? "bg-amber-500" : "bg-slate-400";
  return (
    <li className="relative grid grid-cols-[16px_minmax(0,1fr)] gap-3 rounded-lg py-2 pl-0.5 pr-2 transition-colors hover:bg-accent/[0.04]">
      <span className={`relative z-10 mt-1.5 h-2.5 w-2.5 rounded-full ring-4 ring-card ${dot}`} />
      <div className="min-w-0 wrap-anywhere">
        <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
          <span className="text-sm font-medium">
            {title}
            {state ? <span className="whitespace-nowrap text-xs text-slate-600"> · {t(retired ?? `metrics.alerts.status.${state}`)}</span> : null}
          </span>
          <span className="text-xs text-muted-foreground">{formatDateTime(event.timestamp * 1000, locale)}</span>
        </div>
        {summary ? <p className="mt-1 text-sm text-slate-600">{summary}</p> : null}
        {full ? (
          <details>
            <summary className="h-9 cursor-pointer rounded-md text-xs font-medium leading-9 text-slate-600 focus-visible:outline-offset-[-2px]">
              {t("metrics.panel.eventDetails")}
            </summary>
            <pre className="overflow-auto whitespace-pre-wrap rounded-lg bg-muted p-2 text-xs text-slate-700">
              {JSON.stringify({ kind: event.kind, ...details }, null, 2)}
            </pre>
          </details>
        ) : null}
      </div>
    </li>
  );
}
