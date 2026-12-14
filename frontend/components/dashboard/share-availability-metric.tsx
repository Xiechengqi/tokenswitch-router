"use client";

import * as React from "react";
import { Modal } from "@heroui/react";
import { Info } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ShareMarketListing, ShareView } from "@/lib/types";
import { shareAccountHealthPresentation } from "@/lib/share-health";
import { formatDateTime } from "@/lib/utils";
import { ShareModelHealthHeatmap } from "./share-model-health-heatmap";

const percent = (rate?: number | null) =>
  rate == null ? "—" : `${rate.toFixed(1)}%`;

function reasonLabel(code?: string | null) {
  switch (code) {
    case "probe_succeeded":
    case "legacy_probe_succeeded":
      return "availability.ok";
    case "probe_degraded":
      return "availability.slow";
    case "provider_auth":
    case "provider_missing_credential":
      return "availability.auth";
    case "provider_model_not_found":
    case "provider_protocol_rejected":
    case "provider_invalid_config":
      return "availability.config";
    case "quota_blocked":
      return "availability.quota";
    case "upstream_rate_limited":
      return "dashboard.modelHealth.rateLimited";
    case "upstream_timeout":
      return "availability.timeout";
    case "upstream_network":
    case "upstream_stream_incomplete":
    case "upstream_failure":
      return "availability.upstream";
    case "legacy_probe_failed":
    case "probe_failed":
      return "availability.failed";
    default:
      return "availability.unknown";
  }
}

export function ShareAvailabilityMetric({
  share,
  inline = false,
}: {
  share: ShareView | ShareMarketListing;
  inline?: boolean;
}) {
  const { t, locale } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const a = share.availability24h;
  const tunnel = "reliability" in share ? share.reliability : share;
  const status = share.liveModelHealthStatus ?? share.modelHealthStatus;
  const app = status?.appType;
  const fingerprint =
    "appRuntimes" in share &&
    (app === "codex" || app === "claude" || app === "gemini")
      ? share.appRuntimes?.[app]?.modelProbe?.healthFingerprint
      : undefined;
  const health = shareAccountHealthPresentation(status, fingerprint, locale);
  const unavailable = health.state === "unavailable";
  const label = t("availability.title");
  const sample = a?.observedChecks ?? 0;
  const coverage = a?.coverageRate ?? 0;
  const value =
    sample > 0 && sample < 6 && a
      ? t("availability.monitoring", {
          count: `${a.successfulChecks}/${sample}`,
        })
      : coverage < 60
        ? "—"
        : percent(a?.rate);
  const warning =
    !a || !sample || coverage < 60
      ? t("availability.insufficient")
      : coverage < 90
        ? t("availability.low")
        : sample >= 6 && sample < 24
          ? t("availability.few")
          : null;
  const tone =
    !a?.sufficientCoverage || a.rate == null
      ? "text-slate-700"
      : a.rate < 90
        ? "text-rose-700"
        : a.rate < 98
          ? "text-amber-700"
          : unavailable
            ? "text-slate-700"
            : "text-emerald-700";
  const lines = [
    health.title,
    warning,
    a?.probeApp &&
      t("dashboard.healthCalendar.currentProbe", {
        app: a.probeApp,
        model: a.probeModel || "—",
      }),
    a?.mixedEpoch && t("availability.mixed"),
    a &&
      t("availability.model", {
        rate: percent(a.modelSuccessRate),
        ok: a.successfulChecks,
        failed: a.failedChecks,
      }),
    a && t("availability.offline", { count: a.routeUnavailableChecks }),
    a &&
      t("availability.coverage", {
        rate: percent(a.coverageRate),
        observed: sample,
        expected: a.expectedChecks,
        gaps: a.monitoringGapChecks,
      }),
    a && t("availability.verified", { rate: percent(a.verifiedRate) }),
    a?.latestCheckedAt &&
      t("availability.latest", {
        time: formatDateTime(a.latestCheckedAt * 1000, locale),
        reason: t(reasonLabel(a.latestReasonCode)),
      }),
    a &&
      a.consecutiveFailures > 0 &&
      t("availability.streak", { count: a.consecutiveFailures }),
    t("availability.tunnel", {
      rate: percent(tunnel.observedMinutes24h ? tunnel.onlineRate24h : null),
      minutes: tunnel.observedMinutes24h ?? 0,
      coverage: percent(tunnel.observationCoverage24h),
    }),
  ].filter((line): line is string => typeof line === "string" && !!line);
  return (
    <div
      className="min-w-0"
      data-no-card-open
      data-no-row-drawer
      onClick={(event) => event.stopPropagation()}
    >
      <button
        type="button"
        aria-haspopup="dialog"
        title={lines.join("\n")}
        onClick={() => setOpen(true)}
        className={`flex max-w-full cursor-pointer flex-wrap gap-x-1 rounded text-left text-[11px] hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring ${inline ? "items-center" : "flex-col items-start"}`}
      >
        <span className="inline-flex items-center gap-1 text-muted-foreground">
          {label}
          <Info size={11} aria-hidden />
        </span>
        <strong className={`tabular-nums ${tone}`}>{value}</strong>
        {warning && <span className="text-amber-800">{warning}</span>}
        {unavailable && (
          <span className="font-semibold text-rose-700">
            {t("availability.now")}
          </span>
        )}
      </button>
      {open && (
        <Modal.Backdrop isOpen onOpenChange={setOpen}>
          <Modal.Container placement="center">
            <Modal.Dialog className="max-h-[90dvh] w-[min(42rem,94vw)] max-w-none">
              <Modal.CloseTrigger />
              <Modal.Header>
                <Modal.Heading>
                  {label} · {percent(a?.rate)}
                </Modal.Heading>
              </Modal.Header>
              <Modal.Body className="min-h-0 overflow-y-auto pb-5">
                <div className="grid min-w-0 grid-cols-1 gap-2 break-words text-sm">
                  <p className="text-xs text-slate-600">
                    {t("availability.formula")}
                  </p>
                  {lines.map((line, index) => (
                    <p
                      key={line}
                      className={
                        index === 0 && unavailable
                          ? "font-semibold text-rose-700"
                          : undefined
                      }
                    >
                      {line}
                    </p>
                  ))}
                  <ShareModelHealthHeatmap shareId={share.shareId} />
                </div>
              </Modal.Body>
            </Modal.Dialog>
          </Modal.Container>
        </Modal.Backdrop>
      )}
    </div>
  );
}
