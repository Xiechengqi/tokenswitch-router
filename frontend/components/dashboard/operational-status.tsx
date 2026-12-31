"use client";

import * as React from "react";
import { AlertTriangle, CheckCircle2, CircleOff, Clock3, PauseCircle, RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { DashboardClient, OperationalReason, OperationalState, OperationalSummary, ShareRouteHealth, ShareServiceReadiness, ShareView } from "@/lib/types";
import { formatDateTime, formatRelativeTime } from "@/lib/utils";

export function shareIsEnabled(share: ShareView) {
  const status = String(share.shareStatus || "").trim().toLowerCase();
  // Unreadable settings still count against service availability.
  return status === "active" || status === "unavailable";
}

export function summarizeShareAvailability(shares: ShareView[]) {
  const enabledShares = shares.filter(shareIsEnabled);
  let availableCount = 0;
  let degradedCount = 0;
  let reconnectingCount = 0;
  let offlineCount = 0;
  let routeOnlineCount = 0;

  for (const share of enabledShares) {
    if (share.isOnline) routeOnlineCount += 1;
    const state = shareOperationalSummary(share).state;
    if (shareServiceReadiness(share).ready) availableCount += 1;
    if (state === "reconnecting") reconnectingCount += 1;
    else if (state === "degraded") degradedCount += 1;
    else if (state === "offline") offlineCount += 1;
  }

  return {
    enabledCount: enabledShares.length,
    availableCount,
    degradedCount,
    reconnectingCount,
    offlineCount,
    routeOnlineCount,
    issueCount: enabledShares.length - availableCount,
  };
}

function fallbackShareSummary(share: ShareView): OperationalSummary {
  const status = String(share.shareStatus || "").trim().toLowerCase();
  if (status === "unavailable") {
    return {
      state: "degraded",
      primaryReason: { code: "settings_unreadable", severity: "critical", entityType: "share", entityId: share.shareId },
      additionalReasonCount: 0,
    };
  }
  if (status !== "active") {
    return {
      state: "disabled",
      primaryReason: { code: status === "expired" ? "expired" : "manually_disabled", severity: status === "expired" ? "critical" : "info", entityType: "share", entityId: share.shareId },
      additionalReasonCount: 0,
    };
  }
  if (share.routeState === "reconnecting") {
    return { state: "reconnecting", primaryReason: { code: "route_reconnecting", severity: "info", entityType: "share", entityId: share.shareId, startedAt: share.routeStateSince }, additionalReasonCount: 0 };
  }
  if (!share.isOnline) {
    return { state: "offline", primaryReason: { code: "route_offline", severity: "critical", entityType: "share", entityId: share.shareId }, additionalReasonCount: 0 };
  }
  if (share.canManage && share.activeEdit?.status === "rejected") {
    return { state: "degraded", primaryReason: { code: "edit_failed", severity: "critical", entityType: "share", entityId: share.shareId, startedAt: share.activeEdit.updatedAt }, additionalReasonCount: 0 };
  }
  if (share.canManage && share.activeEdit?.status === "pending") {
    return { state: "degraded", primaryReason: { code: "edit_pending", severity: "warning", entityType: "share", entityId: share.shareId, startedAt: share.activeEdit.updatedAt }, additionalReasonCount: 0 };
  }
  const check = share.routeHealth;
  const failure = check?.status === "unhealthy" ? check.reason : check?.previousFailureReason;
  if (failure || (check?.status !== "healthy" && share.healthChecks?.at(-1)?.isHealthy === false)) {
    return {
      state: "degraded",
      primaryReason: {
        code: "health_check_failed", severity: "warning", entityType: "share",
        entityId: share.shareId, currentValue: failure,
      },
      additionalReasonCount: 0,
    };
  }
  return { state: "online", additionalReasonCount: 0 };
}

export function shareOperationalSummary(share: ShareView): OperationalSummary {
  return share.operationalSummary || fallbackShareSummary(share);
}

export function shareServiceReadiness(share: ShareView): ShareServiceReadiness {
  if (share.serviceReadiness) return share.serviceReadiness;
  const summary = shareOperationalSummary(share);
  return {
    ready: summary.state === "online",
    primaryBlocker: summary.state === "online" ? undefined : summary.primaryReason,
    additionalBlockerCount: summary.state === "online" ? 0 : summary.additionalReasonCount,
  };
}

export function clientOperationalSummary(client: DashboardClient, _shares: ShareView[] = []): OperationalSummary {
  if (client.operationalSummary) return client.operationalSummary;
  if (client.clientTunnel) {
    if (client.clientTunnel.enabled && client.clientTunnel.routeState === "reconnecting") {
      return {
        state: "reconnecting",
        primaryReason: { code: "route_reconnecting", severity: "info", entityType: "client", entityId: client.installation.id, startedAt: client.clientTunnel.routeStateSince },
        additionalReasonCount: 0,
      };
    }
    if (!client.clientTunnel.enabled || !client.clientTunnel.online) {
      return {
        state: "offline",
        primaryReason: { code: "route_offline", severity: "critical", entityType: "client", entityId: client.installation.id },
        additionalReasonCount: 0,
      };
    }
  }
  const latestHealth = client.healthChecks?.at(-1);
  if (latestHealth && !latestHealth.isHealthy) {
    return {
      state: "degraded",
      primaryReason: {
        code: "health_check_failed",
        severity: "warning",
        entityType: "client",
        entityId: client.installation.id,
      },
      additionalReasonCount: 0,
    };
  }
  return { state: "online", additionalReasonCount: 0 };
}

export function operationalStateRank(state: OperationalState) {
  return state === "offline" ? 0 : state === "degraded" ? 1 : state === "reconnecting" ? 2 : state === "maintenance" ? 3 : state === "online" || state === "available" ? 4 : 5;
}

export function useStableOperationalRanks(entries: Array<{ id: string; state: OperationalState }>, settleMs = 15_000) {
  const memory = React.useRef(new Map<string, { observed: OperationalState; observedAt: number; committed: OperationalState }>());
  const now = Date.now();
  const activeIds = new Set(entries.map((entry) => entry.id));
  for (const id of memory.current.keys()) {
    if (!activeIds.has(id)) memory.current.delete(id);
  }
  const ranks = new Map<string, number>();
  for (const entry of entries) {
    const existing = memory.current.get(entry.id);
    if (!existing) {
      memory.current.set(entry.id, { observed: entry.state, observedAt: now, committed: entry.state });
      ranks.set(entry.id, operationalStateRank(entry.state));
      continue;
    }
    if (existing.observed !== entry.state) {
      existing.observed = entry.state;
      existing.observedAt = now;
    } else if (existing.committed !== entry.state && now - existing.observedAt >= settleMs) {
      existing.committed = entry.state;
    }
    ranks.set(entry.id, operationalStateRank(existing.committed));
  }
  return ranks;
}

export function operationalStateLabel(state: OperationalState, t: ReturnType<typeof useLocaleText>["t"]) {
  if (state === "online") return t("common.online");
  if (state === "available") return t("dashboard.available");
  if (state === "reconnecting") return t("dashboard.reconnecting");
  if (state === "degraded") return t("dashboard.degraded");
  if (state === "offline") return t("common.offline");
  if (state === "maintenance") return t("dashboard.maintenance");
  return t("dashboard.disabled");
}

function routeReasonLabel(reason: string | undefined, t: ReturnType<typeof useLocaleText>["t"]) {
  switch (reason) {
    case "probe_public_timeout": return t("dashboard.routeCheck.publicTimeout");
    case "probe_public_transport": return t("dashboard.routeCheck.publicTransport");
    case "probe_public_http_error": return t("dashboard.routeCheck.publicHttp");
    case "probe_public_unverified": return t("dashboard.routeCheck.publicUnverified");
    case "probe_client_timeout": return t("dashboard.routeCheck.clientTimeout");
    case "probe_client_unreachable": return t("dashboard.routeCheck.clientUnreachable");
    case "probe_client_rejected": return t("dashboard.routeCheck.clientRejected");
    case "probe_client_error": return t("dashboard.routeCheck.clientError");
    case "probe_router_busy": return t("dashboard.routeCheck.routerBusy");
    case "probe_router_error": return t("dashboard.routeCheck.routerError");
    case "probe_late_response": return t("dashboard.routeCheck.late");
    case "probe_busy": return t("dashboard.routeCheck.busy");
    case "active_route_unprobeable": return t("dashboard.routeCheck.unavailable");
    case "route_offline": return t("dashboard.reason.routeOffline");
    case "route_reconnecting": return t("dashboard.reason.routeReconnecting");
    default: return undefined;
  }
}

export function routeCheckLabel(check: ShareRouteHealth, t: ReturnType<typeof useLocaleText>["t"]) {
  if (check.status === "healthy") return t("dashboard.routeCheck.ok");
  const reason = routeReasonLabel(check.reason, t);
  if (check.status === "unhealthy") return reason || t("dashboard.reason.healthCheckFailed");
  if (!reason) return t("dashboard.routeCheck.unconfirmed");
  return check.consecutiveFailures > 0 ? `${reason} · ${t("dashboard.routeCheck.pending")}` : reason;
}

export function routeFailureLabel(reason: OperationalReason, check: ShareRouteHealth, t: ReturnType<typeof useLocaleText>["t"]) {
  if (check.status === "unhealthy") return routeCheckLabel(check, t);
  return [t("dashboard.routeCheck.previousFailure"), operationalReasonLabel(reason, t)].join(" · ");
}

export function routeFailureCount(check: ShareRouteHealth, t: ReturnType<typeof useLocaleText>["t"]) {
  return check.status === "unhealthy" && check.consecutiveFailures > 0
    ? t("dashboard.routeCheck.failures", { count: check.consecutiveFailures })
    : null;
}

export function operationalReasonLabel(reason: OperationalReason | undefined, t: ReturnType<typeof useLocaleText>["t"]) {
  if (!reason) return t("dashboard.healthy");
  const current = reason.currentValue || "-";
  const threshold = reason.threshold || "-";
  switch (reason.code) {
    case "route_reconnecting": return t("dashboard.reason.routeReconnecting");
    case "route_offline": return t("dashboard.reason.routeOffline");
    case "health_check_failed": return routeReasonLabel(reason.currentValue, t) || t("dashboard.reason.healthCheckFailed");
    case "no_online_shares": return t("dashboard.reason.noOnlineShares");
    case "partial_share_outage": return t("dashboard.reason.partialShareOutage", { current, total: threshold });
    case "parallel_capacity_full": return t("dashboard.reason.parallelFull", { current, total: threshold });
    case "parallel_capacity_warning": return t("dashboard.reason.parallelWarning", { current, total: threshold });
    case "usage_limit_warning": return t("dashboard.reason.usageWarning", { current, total: threshold });
    case "expired": return t("dashboard.reason.expired");
    case "expires_soon": return t("dashboard.reason.expiresSoon");
    case "provider_unavailable": return t("dashboard.reason.providerUnavailable");
    case "provider_degraded": return t("dashboard.reason.providerDegraded");
    case "model_health_unknown": return t("dashboard.reason.modelHealthUnknown");
    case "medium_latency": return t("dashboard.reason.mediumLatency", { value: formatOperationalLatencyValue(current) });
    case "high_latency": return t("dashboard.reason.highLatency", { value: formatOperationalLatencyValue(current) });
    case "edit_pending": return t("dashboard.reason.editPending");
    case "edit_failed": return t("dashboard.reason.editFailed");
    case "maintenance_enabled": return t("dashboard.reason.maintenance");
    case "settings_unreadable": return t("dashboard.reason.settingsUnreadable");
    case "manually_disabled": return t("dashboard.reason.disabled");
    default: return String(reason.code).replaceAll("_", " ");
  }
}

export function operationalImpactLabel(kind: "client" | "share", reason: OperationalReason | undefined, t: ReturnType<typeof useLocaleText>["t"]) {
  if (!reason) return t("dashboard.impact.none");
  if (reason.code === "route_reconnecting") return t("dashboard.impact.routeReconnecting");
  if (reason.code === "health_check_failed" && kind === "share") return t("dashboard.routeCheck.impact");
  if (reason.code === "route_offline" || reason.code === "no_online_shares") return t("dashboard.impact.routeOffline");
  if (reason.code === "parallel_capacity_full") return t("dashboard.impact.capacityFull");
  if (reason.code === "provider_unavailable") return t("dashboard.impact.providerUnavailable");
  if (reason.code === "settings_unreadable") return t("dashboard.impact.settingsUnreadable");
  if (reason.code === "maintenance_enabled" || reason.code === "manually_disabled") return t("dashboard.impact.disabled");
  return t("dashboard.impact.degraded");
}

function formatOperationalLatencyValue(value: string) {
  const ms = Number(value);
  if (!Number.isFinite(ms) || ms <= 0) return value;
  const seconds = ms / 1000;
  if (seconds < 10) return `${seconds.toFixed(2)}s`;
  if (seconds < 100) return `${seconds.toFixed(1)}s`;
  return `${Math.round(seconds)}s`;
}

type ClientDeadline = { at: string; due: boolean; label: "dashboard.marketUnlistAt" | "dashboard.removalAt" };

export function clientOfflineDeadline(client: DashboardClient, now = Date.now()): ClientDeadline | undefined {
  if (clientOperationalSummary(client).state !== "offline") return;
  const listed = client.installation.marketListed;
  const at = listed ? client.marketUnlistAt : client.removalAt;
  if (!at) return;
  const timestamp = Date.parse(at);
  if (!Number.isFinite(timestamp)) return;
  return { at, due: timestamp <= now, label: listed ? "dashboard.marketUnlistAt" : "dashboard.removalAt" };
}

export function OperationalStatusPill({ summary, className = "" }: { summary: OperationalSummary; className?: string }) {
  const { t } = useLocaleText();
  const state = summary.state;
  const style = state === "online" || state === "available"
    ? "border-emerald-200 bg-emerald-50 text-emerald-700"
    : state === "reconnecting"
      ? "border-sky-200 bg-sky-50 text-sky-700"
    : state === "degraded"
      ? "border-amber-200 bg-amber-50 text-amber-700"
      : state === "offline"
        ? "border-rose-200 bg-rose-50 text-rose-700"
        : state === "maintenance"
          ? "border-blue-200 bg-blue-50 text-blue-700"
          : "border-slate-200 bg-slate-100 text-slate-600";
  const Icon = state === "online" || state === "available" ? CheckCircle2 : state === "reconnecting" ? RefreshCw : state === "degraded" ? AlertTriangle : state === "offline" ? CircleOff : state === "maintenance" ? Clock3 : PauseCircle;
  return <span className={`inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full border px-2.5 text-[11px] font-semibold ${style} ${className}`}><Icon className="h-3 w-3" />{operationalStateLabel(state, t)}</span>;
}

function RouteCheckLine({ check, showReason }: { check: ShareRouteHealth; showReason: boolean }) {
  const { locale, t } = useLocaleText();
  const tone = check.status === "healthy" ? "text-emerald-700" : check.status === "unhealthy" ? "text-amber-800" : "text-slate-700";
  const failures = routeFailureCount(check, t);
  return (
    <div className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-1 text-xs text-slate-600">
      <span className="font-medium">{t("dashboard.routeCheck.last")}</span>
      {showReason ? <span className={tone}>{routeCheckLabel(check, t)}</span> : null}
      {failures ? <span className="text-amber-800">{failures}</span> : null}
      <span className="ml-auto tabular-nums">{formatDateTime(check.checkedAt * 1000, locale)}</span>
    </div>
  );
}

export function OperationalDiagnosis({
  summary,
  kind,
  deadline,
  routeHealth,
}: {
  summary: OperationalSummary;
  kind: "client" | "share";
  deadline?: ClientDeadline;
  routeHealth?: ShareRouteHealth;
}) {
  const { locale, t } = useLocaleText();
  const reason = summary.primaryReason;
  if (kind === "share" && (summary.state === "online" || summary.state === "available")) {
    return routeHealth ? <RouteCheckLine check={routeHealth} showReason /> : null;
  }
  const routeFailure = reason?.code === "health_check_failed" && routeHealth
    ? routeFailureLabel(reason, routeHealth, t)
    : undefined;
  return (
    <section className="grid gap-3 rounded-lg border bg-slate-50 p-3" aria-label={t("dashboard.diagnosis")}>
      <div className="flex items-center justify-between gap-3">
        <OperationalStatusPill summary={summary} />
        {summary.changedAt && !routeFailure ? <span className="text-[11px] text-muted-foreground">{t("dashboard.since")} {formatRelativeTime(summary.changedAt, locale)}</span> : null}
        {summary.changedAt && routeFailure && routeHealth?.status === "unknown" ? (
          <span className="text-[11px] tabular-nums text-muted-foreground">{formatDateTime(summary.changedAt, locale)}</span>
        ) : null}
      </div>
      <div className="grid gap-1">
        <strong className="text-sm text-foreground">{routeFailure || operationalReasonLabel(reason, t)}</strong>
        <span className="text-xs leading-5 text-muted-foreground">{operationalImpactLabel(kind, reason, t)}</span>
        {deadline?.label === "dashboard.marketUnlistAt" ? (
          <span className="text-xs leading-5 text-slate-700">{t("dashboard.marketUnlistHint")}</span>
        ) : null}
        {summary.additionalReasonCount > 0 ? <span className="text-[11px] font-medium text-amber-700">{t("dashboard.otherIssues", { count: summary.additionalReasonCount })}</span> : null}
      </div>
      {routeHealth ? <RouteCheckLine check={routeHealth} showReason={!routeFailure || routeHealth.status !== "unhealthy"} /> : null}
    </section>
  );
}
