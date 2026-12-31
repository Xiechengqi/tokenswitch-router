"use client";

import { Alert, Button, Card, Chip, Input, Tooltip } from "@heroui/react";
import {
  BellOff,
  BellRing,
  Check,
  CheckCheck,
  CircleAlert,
  Clock3,
  Loader2,
  MonitorCheck,
  MonitorX,
  RefreshCw,
  Users,
} from "lucide-react";
import * as React from "react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  acknowledgeAlertIncident,
  closeAlertIncident,
  getOwnerAlertEmail,
  resumeAlertIncident,
  retryAlertDelivery,
  silenceAlertIncident,
} from "@/lib/api";
import { alertChannelLabel, retiredAlertLabel, type OwnerAlertEmail } from "@/lib/alerting";
import type { MessageKey } from "@/lib/i18n";
import type {
  AlertChannelState,
  AlertDelivery,
  AlertIncident,
  AlertingOverview,
  ClientMetricsItem,
  ClientMetricsSnapshot,
  MetricsSeriesResponse,
} from "@/lib/types";
import { formatNumber } from "./metrics-utils";
import { formatDateTime } from "@/lib/utils";
import { KpiGrid, MetricKpiCard } from "./metrics-cards";
import { type ChartState, ResourceTrendChart } from "./metrics-charts";
import { IncidentSummary } from "./incident-summary";
import { OffsiteAlertNotice } from "./entry-health";
import { SimpleTable } from "./simple-table";

export function ClientsTab({
  clients,
  series,
  state,
}: {
  clients?: ClientMetricsSnapshot | null;
  series: MetricsSeriesResponse | null;
  state: ChartState;
}) {
  const { t } = useLocaleText();
  const points = series?.clients || [];
  return (
    <div className="grid min-w-0 animate-fade-in-up grid-cols-1 gap-5">
      <KpiGrid>
        <MetricKpiCard
          label={t("metrics.clients.total")}
          value={formatNumber(clients?.total)}
          detail={t("metrics.clients.monitored", { count: formatNumber(clients?.monitored) })}
          icon={<Users />}
          spark={points.map((point) => point.total)}
        />
        <MetricKpiCard
          label={t("metrics.clients.online")}
          value={formatNumber(clients?.online)}
          detail={t("metrics.clients.onlineDesc")}
          icon={<MonitorCheck />}
          tone="default"
          spark={points.map((point) => point.online)}
        />
        <MetricKpiCard
          label={t("metrics.clients.offline")}
          value={formatNumber(clients?.offline)}
          detail={t("metrics.clients.offlineDesc")}
          icon={<MonitorX />}
          tone={(clients?.offline || 0) > 0 ? "critical" : "default"}
          spark={points.map((point) => point.offline)}
        />
        <MetricKpiCard
          label={t("metrics.clients.recovering")}
          value={formatNumber(clients?.recovering)}
          detail={t("metrics.clients.recoveringDesc")}
          icon={<RefreshCw />}
          tone={(clients?.recovering || 0) > 0 ? "warning" : "default"}
          spark={points.map((point) => point.recovering)}
        />
      </KpiGrid>

      <ResourceTrendChart
        range={series?.range}
        title={t("metrics.clients.trend")}
        maxMode="auto"
        state={state}
        series={[
          { label: t("metrics.clients.online"), color: "#10B981", values: points.map((point) => point.online) },
          { label: t("metrics.clients.recovering"), color: "#F59E0B", values: points.map((point) => point.recovering) },
          { label: t("metrics.clients.offline"), color: "#EF4444", values: points.map((point) => point.offline) },
          { label: t("metrics.clients.unknown"), color: "#64748B", values: points.map((point) => point.unknown) },
        ]}
        timestamps={points.map((point) => point.timestamp)}
      />

      <Card className="rounded-xl">
        <Card.Header>
          <Card.Title>{t("metrics.clients.inventory")}</Card.Title>
          <Card.Description>{t("metrics.clients.inventoryDesc")}</Card.Description>
        </Card.Header>
        <Card.Content>
          <SimpleTable
            empty={t("metrics.table.noData")}
            headers={[
              t("metrics.clients.client"),
              t("metrics.clients.status"),
              t("metrics.clients.platform"),
              t("metrics.clients.lastSeen"),
              t("metrics.clients.offlineSince"),
              t("metrics.clients.episode"),
            ]}
            rows={(clients?.items || []).map((item) => [
              <div key="client" className="min-w-[160px]">
                <div className="font-medium">{item.clientLabel}</div>
                <div className="font-mono text-[11px] text-muted-foreground">{item.installationId}</div>
              </div>,
              <ClientStatusChip key="status" item={item} now={clients?.timestamp ?? 0} t={t} />,
              <div key="platform" className="min-w-[110px]">
                <div>{item.platform || "-"}</div>
                <div className="text-xs text-muted-foreground">{item.appVersion || "-"}</div>
              </div>,
              item.lastHeartbeatAt ? formatDateTime(item.lastHeartbeatAt * 1000) : "-",
              item.offlineSince ? formatDateTime(item.offlineSince * 1000) : "-",
              formatNumber(item.offlineEpisode),
            ])}
          />
        </Card.Content>
      </Card>
    </div>
  );
}

type IncidentAction = "acknowledge" | "close" | "silence" | "resume";

export function AlertsTab({
  focusedId,
  overview,
  onReload,
}: {
  focusedId: string | null;
  overview: AlertingOverview | null;
  onReload: () => Promise<void>;
}) {
  const { t } = useLocaleText();
  const [note, setNote] = React.useState("");
  const [silenceDuration, setSilenceDuration] = React.useState("3600");
  const [busy, setBusy] = React.useState("");
  const [error, setError] = React.useState("");
  const [success, setSuccess] = React.useState("");
  // Undefined while loading, so the notice never flashes the wrong sentence.
  const [email, setEmail] = React.useState<OwnerAlertEmail | null>();
  React.useEffect(() => {
    let active = true;
    getOwnerAlertEmail().catch(() => null).then((value) => { if (active) setEmail(value); });
    return () => { active = false; };
  }, []);
  const focused = overview?.incidents.find((row) => row.id === focusedId);
  const others = (overview?.incidents || []).filter((row) => row.id !== focusedId);
  const active = others.filter((row) => !row.resolvedAt);
  const history = others.filter((row) => row.resolvedAt);
  const incidentRow = (incident: AlertIncident) => <IncidentRow key={incident.id} incident={incident} busy={busy}
    silenceDuration={Number(silenceDuration)} onAction={(action) => void runIncidentAction(incident, action)} />;
  const failedDeliveryCount = overview?.failedDeliveryCount || 0;

  return (
    <div className="grid min-w-0 animate-fade-in-up grid-cols-1 gap-3 sm:gap-5">
      <OffsiteAlertNotice channels={email === undefined ? undefined : overview?.channels} email={email} t={t} />
      {error ? <Alert status="danger" className="!text-slate-900">{error}</Alert> : null}
      {success ? <Alert status="success" className="!text-slate-900">{success}</Alert> : null}
      {focusedId && overview ? <Card className="rounded-xl">
        <Card.Header><Card.Title>{t("metrics.llm.focusedIncident")}</Card.Title></Card.Header>
        <Card.Content>{focused ? incidentRow(focused) : t("metrics.llm.incidentExpired")}</Card.Content>
      </Card> : null}

      <KpiGrid compact>
        <MetricKpiCard
          compact
          label={t("metrics.alerts.active")}
          value={formatNumber(overview?.activeCount)}
          detail={t("metrics.alerts.activeDesc")}
          icon={<CircleAlert />}
          tone={(overview?.activeCount || 0) > 0 ? "warning" : "default"}
        />
        <MetricKpiCard
          compact
          label={t("metrics.alerts.critical")}
          value={formatNumber(overview?.criticalCount)}
          detail={t("metrics.alerts.criticalDesc")}
          icon={<MonitorX />}
          tone={(overview?.criticalCount || 0) > 0 ? "critical" : "default"}
        />
        <MetricKpiCard
          compact
          label={t("metrics.alerts.failedDeliveries")}
          value={formatNumber(overview?.failedDeliveryCount)}
          detail={t("metrics.alerts.failedDeliveriesDesc")}
          icon={<RefreshCw />}
          tone={failedDeliveryCount > 0 ? "warning" : "default"}
        />
        <MetricKpiCard
          compact
          label={t("metrics.alerts.resolved")}
          value={formatNumber(overview?.resolvedCount)}
          detail={t("metrics.alerts.historyDesc")}
          icon={<Check />}
        />
      </KpiGrid>

      <Card className="rounded-xl">
        <Card.Header>
          <Card.Title>{t("metrics.alerts.incidents")}</Card.Title>
          <Card.Description>{t("metrics.alerts.incidentsDesc")}</Card.Description>
        </Card.Header>
        <Card.Content className="grid min-w-0 grid-cols-1 gap-3">
          <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,42%)] gap-2 border-b pb-3 md:grid-cols-[minmax(0,1fr)_180px]">
            <Input
              className="h-9 min-w-0 border-input"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder={t("metrics.alerts.notePlaceholder")}
              aria-label={t("metrics.alerts.notePlaceholder")}
            />
            <CompactSelect
              triggerClassName="h-9 border-input"
              value={silenceDuration}
              onChange={setSilenceDuration}
              ariaLabel={t("metrics.alerts.silenceDuration")}
              options={[
                { value: "3600", label: t("metrics.alerts.silence1h") },
                { value: "21600", label: t("metrics.alerts.silence6h") },
                { value: "86400", label: t("metrics.alerts.silence24h") },
                { value: "604800", label: t("metrics.alerts.silence7d") },
              ]}
            />
          </div>
          {active.length ? (
            <div className="grid min-w-0 grid-cols-1 gap-2">{active.map(incidentRow)}</div>
          ) : !focused || focused.resolvedAt ? (
            <p className="py-3 text-sm text-muted-foreground">{t("metrics.alerts.noActive")}</p>
          ) : null}
          {history.length > 0 ? <details className="min-w-0">
            <summary className="h-9 cursor-pointer rounded-md text-sm leading-9 focus-visible:outline-offset-[-2px]">{t("metrics.alerts.resolved")}</summary>
            <div className="mt-2 grid min-w-0 grid-cols-1 gap-2">{history.map(incidentRow)}</div>
          </details> : null}
        </Card.Content>
      </Card>

      <Card className="rounded-xl">
        <Card.Header>
          <Card.Title>{t("metrics.alerts.channels")}</Card.Title>
          <Card.Description>{t("metrics.alerts.channelsDesc")}</Card.Description>
        </Card.Header>
        <Card.Content className="grid gap-2 md:grid-cols-2">
          {(overview?.channels || []).map((channel) => <ChannelRow key={channel.channel} channel={channel} />)}
        </Card.Content>
      </Card>

      <Card className="rounded-xl">
        <Card.Header>
          <Card.Title>{t("metrics.alerts.deliveries")}</Card.Title>
          <Card.Description>{t("metrics.alerts.deliveriesDesc")}</Card.Description>
        </Card.Header>
        <Card.Content>
          <SimpleTable
            empty={t("metrics.table.noData")}
            headers={[
              t("metrics.alerts.channel"),
              t("metrics.alerts.deliveryStatus"),
              t("metrics.alerts.attempts"),
              t("metrics.alerts.updated"),
              t("metrics.alerts.error"),
              t("common.actions"),
            ]}
            rows={(overview?.deliveries || []).map((delivery) => [
              alertChannelLabel(delivery.channel),
              <DeliveryStatusChip key="status" delivery={delivery} />,
              formatNumber(delivery.attempts),
              formatDateTime(delivery.updatedAt * 1000),
              <span key="error" className="block max-w-[320px] break-words text-xs text-muted-foreground">{delivery.lastError || "-"}</span>,
              <Button
                key="retry"
                className="h-9 focus-visible:outline-offset-[-2px]"
                variant="ghost"
                size="sm"
                onClick={() => void runDeliveryRetry(delivery)}
                isDisabled={!!busy || !["retry", "dead_letter", "suppressed_disabled"].includes(delivery.status)}
              >
                {busy === `delivery:${delivery.id}` ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
                {t("common.retry")}
              </Button>,
            ])}
          />
        </Card.Content>
      </Card>
    </div>
  );

  async function runIncidentAction(incident: AlertIncident, action: IncidentAction) {
    setBusy(`incident:${incident.id}:${action}`);
    setError("");
    setSuccess("");
    try {
      if (action === "acknowledge") await acknowledgeAlertIncident(incident.id, note);
      if (action === "close") await closeAlertIncident(incident.id, note);
      if (action === "silence") await silenceAlertIncident(incident.id, Number(silenceDuration), note);
      if (action === "resume") await resumeAlertIncident(incident.id, note);
      setSuccess(t(`metrics.alerts.action.${action}.success` as MessageKey));
      setNote("");
      await onReload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy("");
    }
  }

  async function runDeliveryRetry(delivery: AlertDelivery) {
    setBusy(`delivery:${delivery.id}`);
    setError("");
    setSuccess("");
    try {
      await retryAlertDelivery(delivery.id);
      setSuccess(t("metrics.alerts.retryQueued"));
      await onReload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy("");
    }
  }
}

export function ClientStatusChip({ item, now, t }: {
  item: ClientMetricsItem;
  now: number;
} & Pick<ReturnType<typeof useLocaleText>, "t">) {
  const { status, monitoringEnabled, clockOffsetMs: offset, entryFailingSince: since } = item;
  const color = status === "online" ? "success" : status === "recovering" ? "warning" : status === "offline" ? "danger" : "default";
  const label = monitoringEnabled ? t(`metrics.clients.status.${status}` as MessageKey) : t("metrics.clients.notMonitored");
  const chip = <Chip color={color} size="sm" variant="soft">{label}</Chip>;
  if (!monitoringEnabled || status !== "online") return chip;
  const clock = offset != null && Math.abs(offset) >= 2000 && Math.abs(offset) <= 60000
    ? t(offset < 0 ? "metrics.clients.clockSlow" : "metrics.clients.clockFast", { seconds: Math.round(Math.abs(offset) / 100) / 10 })
    : null;
  const minutes = since == null ? 0 : Math.floor((now - since) / 60);
  if (!clock && minutes < 10) return chip;
  return (
    <div className="grid min-w-28 max-w-36 justify-items-start gap-1 wrap-anywhere text-xs text-amber-700">
      {chip}
      {clock ? (
        <Tooltip>
          <Tooltip.Trigger role="note" tabIndex={0} aria-description={t("metrics.clients.clockHint")}
            className="-mx-1 px-1 cursor-help rounded-sm focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {clock}
          </Tooltip.Trigger>
          <Tooltip.Content className="max-w-[min(18rem,90vw)]">{t("metrics.clients.clockHint")}</Tooltip.Content>
        </Tooltip>
      ) : null}
      {minutes >= 10 ? <span>{t("metrics.clients.unreachable", { minutes })}</span> : null}
    </div>
  );
}

function ChannelRow({ channel }: { channel: AlertChannelState }) {
  const { t } = useLocaleText();
  return (
    <div className="min-w-0 wrap-anywhere rounded-md border border-slate-300 bg-background p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="font-medium">{alertChannelLabel(channel.channel)}</span>
        <Chip color={channel.status === "healthy" ? "success" : channel.status === "degraded" || channel.status === "misconfigured" ? "danger" : "default"} size="sm" variant="soft">
          {t(`settings.alertChannels.status.${channel.status}` as MessageKey)}
        </Chip>
      </div>
      <p className="mt-2 text-xs text-muted-foreground">
        {channel.lastSuccessAt ? formatDateTime(channel.lastSuccessAt * 1000) : t("metrics.alerts.neverDelivered")}
      </p>
      <ChannelDiagnostic channel={channel} />
    </div>
  );
}

function ChannelDiagnostic({ channel }: { channel: AlertChannelState }) {
  const { t } = useLocaleText();
  if (!channel.lastError && !channel.failureCode && !channel.failureHint) return null;
  const code = channel.failureCode?.trim();
  const key = code
    ? `settings.alertChannels.diagnostic.${code}`
    : "settings.alertChannels.diagnostic.legacy";
  const translated = t(key as MessageKey);
  const hint = translated === key
    ? channel.failureHint || t("settings.alertChannels.diagnostic.legacy")
    : translated;
  const details = channel.failureDetails;
  const resolved = formatDiagnosticAddresses(details?.resolvedAddresses);
  const reachable = formatDiagnosticAddresses(details?.reachableAddresses);
  const dnsError = typeof details?.dnsError === "string" ? details.dnsError : "";
  return (
    <div className="mt-2 rounded-md border border-amber-200 bg-amber-50/70 p-2 text-xs text-amber-950">
      <p className="font-medium">{t("settings.alertChannels.diagnostic.title")}</p>
      <p className="mt-1 leading-5">{hint}</p>
      {channel.lastError || resolved || reachable || dnsError ? (
        <details className="mt-1 text-amber-900/80">
          <summary className="cursor-pointer select-none font-medium">
            {t("settings.alertChannels.diagnostic.details")}
          </summary>
          <div className="mt-1 grid gap-1 break-words font-mono text-[11px]">
            {resolved ? <span>{t("settings.alertChannels.diagnostic.resolved", { addresses: resolved })}</span> : null}
            {reachable ? <span>{t("settings.alertChannels.diagnostic.reachable", { addresses: reachable })}</span> : null}
            {dnsError ? <span>{t("settings.alertChannels.diagnostic.dnsError", { error: dnsError })}</span> : null}
            {channel.lastError ? <span>{channel.lastError}</span> : null}
          </div>
        </details>
      ) : null}
    </div>
  );
}

function formatDiagnosticAddresses(value: unknown) {
  if (!Array.isArray(value)) return "";
  return value.filter((item): item is string => typeof item === "string").join(", ");
}

function IncidentRow({
  incident,
  busy,
  onAction,
}: {
  incident: AlertIncident;
  busy: string;
  silenceDuration: number;
  onAction: (action: IncidentAction) => void;
}) {
  const { t, locale } = useLocaleText();
  const zh = locale.startsWith("zh");
  const trigger = zh ? incident.triggerCopy?.summaryZh : incident.triggerCopy?.summaryEn;
  const retired = retiredAlertLabel(incident.kind, incident.details.reason);
  const { closedBy, evaluation, recoveryMinutes } = incident.details;
  let stateNote = null;
  if (incident.resolvedAt) {
    if (closedBy === "settled") stateNote = t("metrics.alerts.settled");
    if (closedBy === "owner") stateNote = t("metrics.alerts.closedByOwner");
  } else if (incident.closeMode === "record") {
    stateNote = t("metrics.alerts.record");
  } else if (incident.scope === "client" && incident.closeMode === "auto") {
    stateNote = t("metrics.alerts.autoClose");
  } else if (evaluation === "recovering" && typeof recoveryMinutes === "number") {
    const pending = incident.kind === "llm_target_failing" || incident.kind === "token_model_unavailable";
    stateNote = t(pending ? "metrics.alerts.confirmingClear" : "metrics.alerts.recovering", { minutes: recoveryMinutes });
  } else if (evaluation === "unavailable") {
    stateNote = t("metrics.alerts.unavailable");
  } else if (typeof evaluation === "string" && ["awaiting_traffic", "sampling_unavailable", "verifying_recovery", "observing"].includes(evaluation)) {
    stateNote = t(("metrics.llm." + evaluation) as MessageKey);
  }
  const isBusy = busy.startsWith(`incident:${incident.id}:`);
  return (
    <div className="grid min-w-0 grid-cols-1 gap-3 rounded-md border border-slate-300 bg-background p-3 lg:grid-cols-[minmax(0,1fr)_auto] lg:items-center">
      <div className="min-w-0 wrap-anywhere">
        <div className="flex flex-wrap items-center gap-2">
          <Chip color={incident.severity === "critical" ? "danger" : incident.severity === "warning" ? "warning" : "default"} size="sm" variant="soft">
            {t(`metrics.alerts.severity.${incident.severity}` as MessageKey)}
          </Chip>
          <Chip color={incident.status === "firing" ? "danger" : incident.status === "silenced" ? "warning" : "accent"} size="sm" variant="soft">
            {retired ? t(retired) : t(`metrics.alerts.status.${incident.status}` as MessageKey)}
          </Chip>
          <span className="font-medium">{(zh ? incident.copy?.titleZh : incident.copy?.titleEn) || incident.title}</span>
        </div>
        <IncidentSummary incident={incident} locale={locale} t={t} />
        {stateNote ? <p className="mt-1 text-xs text-muted-foreground">{stateNote}</p> : null}
        {trigger ? <p className="mt-1 text-xs text-muted-foreground">{t("metrics.llm.triggerEvidence", { summary: trigger })}</p> : null}
        {incident.resolvedAt ? <p className="mt-1 text-xs text-muted-foreground">{t("metrics.llm.closedAt", { time: formatDateTime(incident.resolvedAt * 1000) })}</p> : null}
        <p className="mt-1 text-xs text-muted-foreground">
          {t("metrics.alerts.started", { time: formatDateTime(incident.startedAt * 1000) })}
          {` · ${t("metrics.alerts.occurrences", { count: incident.occurrenceCount })}`}
        </p>
        {incident.silencedUntil ? (
          <p className="mt-1 flex items-center gap-1 text-xs text-amber-700">
            <Clock3 className="h-3.5 w-3.5" />
            {t("metrics.alerts.silencedUntil", { time: formatDateTime(incident.silencedUntil * 1000) })}
          </p>
        ) : null}
      </div>
      <div className="flex min-w-0 flex-wrap gap-2 lg:justify-end">
        {incident.status === "firing" ? (
          <Button variant="outline" size="sm" className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => onAction("acknowledge")} isDisabled={isBusy}>
            {busy === `incident:${incident.id}:acknowledge` ? <Loader2 className="h-4 w-4 animate-spin" /> : <Check className="h-4 w-4" />}
            {t("metrics.alerts.acknowledge")}
          </Button>
        ) : null}
        {!incident.resolvedAt && incident.status !== "silenced" ? (
          <Button variant="outline" size="sm" className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => onAction("silence")} isDisabled={isBusy}>
            {busy === `incident:${incident.id}:silence` ? <Loader2 className="h-4 w-4 animate-spin" /> : <BellOff className="h-4 w-4" />}
            {t("metrics.alerts.silence")}
          </Button>
        ) : null}
        {incident.status === "acknowledged" || incident.status === "silenced" ? (
          <Button variant="outline" size="sm" className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => onAction("resume")} isDisabled={isBusy}>
            {busy === `incident:${incident.id}:resume` ? <Loader2 className="h-4 w-4 animate-spin" /> : <BellRing className="h-4 w-4" />}
            {t("metrics.alerts.resume")}
          </Button>
        ) : null}
        {!incident.resolvedAt && incident.closeMode === "manual" ? (
          <Button variant="outline" size="sm" className="h-9 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => onAction("close")} isDisabled={isBusy}>
            {busy === `incident:${incident.id}:close` ? <Loader2 className="h-4 w-4 animate-spin" /> : <CheckCheck className="h-4 w-4" />}
            {t("metrics.alerts.close")}
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function DeliveryStatusChip({ delivery }: { delivery: AlertDelivery }) {
  const { t } = useLocaleText();
  const color = delivery.status === "sent" ? "success" : delivery.status === "retry" || delivery.status === "claimed" || delivery.status === "pending" ? "warning" : delivery.status === "dead_letter" ? "danger" : "default";
  return <Chip color={color} size="sm" variant="soft">{t(`metrics.alerts.delivery.${delivery.status}` as MessageKey)}</Chip>;
}
