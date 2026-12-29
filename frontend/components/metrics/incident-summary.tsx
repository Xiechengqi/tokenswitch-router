import type { ReactNode } from "react";
import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { AlertIncident, MetricsHealth, MetricsSnapshot } from "@/lib/types";

type Text = Pick<ReturnType<typeof useLocaleText>, "locale" | "t">;
const textLink = "inline-flex h-9 items-center rounded-md text-sm font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]";
const alertsHref = (id?: string | null) => "/metrics/?tab=alerts" + (id ? "&incident=" + encodeURIComponent(id) : "");

export function AlertStatus({ status, snapshot, children, t }: {
  status: MetricsHealth | "loading";
  snapshot: Pick<MetricsSnapshot, "handledCount" | "firstHandledId"> | null;
  children: ReactNode;
} & Pick<Text, "t">) {
  const count = snapshot?.handledCount ?? 0;
  return (
    <>
      {status === "healthy" || status === "loading" ? children : (
        <a className={textLink} href={alertsHref()}>{children}</a>
      )}
      {count > 0 ? (
        <a className={textLink} href={alertsHref(snapshot?.firstHandledId)}>
          {t("metrics.alerts.handled", { count })}
        </a>
      ) : null}
    </>
  );
}

function incidentText(incident: AlertIncident, { locale, t }: Text) {
  const { copy, title, message, entityKind, entityId, details } = incident;
  const zh = locale === "zh-CN";
  // Older market producers used the English title and a database key as the entire message.
  const fallback = message === title || message.endsWith(`(${entityKind} ${entityId})`) ? "" : message;
  const summary = (zh ? copy?.summaryZh : copy?.summaryEn) || fallback;
  const id = details.orderId ?? details.subscriptionId ??
    (["order", "token_order", "voucher_order", "topup", "subscription", "share_daily", "share_subscription",
      "share_termination", "client_termination", "service_dispute", "earning_lot"].includes(entityKind) ? entityId : null);
  return {
    title: (zh ? copy?.titleZh : copy?.titleEn) || title,
    summary,
    reference: typeof id === "string" && id && !summary.includes(id) ? t("metrics.alerts.reference", { id }) : "",
    action: zh ? copy?.actionZh : copy?.actionEn,
  };
}

export function IncidentSummary({ incident, ...text }: { incident: AlertIncident } & Text) {
  const { summary, action, reference } = incidentText(incident, text);
  const closed = incident.resolvedAt != null || incident.status === "resolved";
  const link = incident.link;
  return (
    <>
      {summary && <p className="mt-1 text-sm">{summary}</p>}
      {reference && <p className="mt-1 text-xs text-slate-600">{reference}</p>}
      {!closed && action && !summary.includes(action) && (
        <p className="mt-1 text-sm text-slate-700"><strong className="mr-1.5 font-medium">{text.t("metrics.alerts.advice")}</strong>{action}</p>
      )}
      {!closed && link && /^\/[a-zA-Z0-9_-][a-zA-Z0-9_/?=&#-]*$/.test(link.href) && (
        <a className={textLink} href={link.href}>{text.t(link.labelKey)}</a>
      )}
    </>
  );
}

export function NeedsAttention({ snapshot, ...text }: {
  snapshot: Pick<MetricsSnapshot, "incidents" | "firingCount"> | null;
} & Text) {
  const firing = snapshot?.incidents?.filter((i) => i.status === "firing" && i.resolvedAt == null) ?? [];
  if (!firing.length) return null;
  const more = (snapshot?.firingCount ?? firing.length) - 3;
  return (
    <section className="min-w-0 rounded-xl border border-amber-300 bg-amber-50 px-4 py-3" aria-labelledby="needs-attention">
      <h3 id="needs-attention" className="text-xs font-semibold uppercase tracking-wide text-amber-800">
        {text.t("metrics.alerts.attention")}
      </h3>
      <ul className="mt-1 grid min-w-0 divide-y divide-amber-200 text-sm">
        {firing.slice(0, 3).map((incident) => {
          const { title, summary, reference, action } = incidentText(incident, text);
          const description = summary || reference || action;
          return (
            <li key={incident.id} className="min-w-0">
              <a href={alertsHref(incident.id)} className="block min-h-9 wrap-anywhere rounded-md py-2 focus-visible:outline-offset-[-2px]">
                <span className="font-medium text-accent hover:underline">{title}</span>
                {description && <span className="mt-0.5 block text-slate-700">{description.split(/(?<=[。！？])|(?<=[.!?])\s/, 1)[0]}</span>}
              </a>
            </li>
          );
        })}
      </ul>
      {more > 0 && <a className={textLink} href={alertsHref()}>{text.t("metrics.alerts.more", { count: more })}</a>}
    </section>
  );
}
