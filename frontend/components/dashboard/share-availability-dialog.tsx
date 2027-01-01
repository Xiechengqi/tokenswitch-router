"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { ChevronDown } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ShareAvailabilityTimeline, ShareMarketListing, ShareView } from "@/lib/types";
import { availabilityValue, percent, useHealth } from "./share-availability-metric";
import { getShareAvailability } from "@/lib/api";
import { ShareAvailabilityStrip } from "./share-availability-timeline";
import { ShareModelHealthHeatmap } from "./share-model-health-heatmap";

export function AvailabilityDialog({
  share,
  onOpenChange,
}: {
  share: ShareView | ShareMarketListing;
  onOpenChange: (open: boolean) => void;
}) {
  const { t } = useLocaleText();
  const [data, setData] = React.useState<ShareAvailabilityTimeline | null>(
    null,
  );
  const [error, setError] = React.useState(false);
  const [attempt, retry] = React.useReducer((n) => n + 1, 0);
  const [expanded, setExpanded] = React.useState<"stats" | "history" | null>(
    null,
  );
  const [days, setDays] = React.useState(30);
  // A dashboard refresh can advance the periodic window while the dialog is open.
  const snapshot = JSON.stringify(share.availability24h);
  React.useEffect(() => {
    const controller = new AbortController();
    setData(null);
    setError(false);
    getShareAvailability(share.shareId, controller.signal)
      .then((result) => {
        if (!controller.signal.aborted) setData(result);
      })
      .catch(() => {
        if (!controller.signal.aborted) setError(true);
      });
    return () => controller.abort();
  }, [share.shareId, snapshot, attempt]);
  const a = data?.summary ?? share.availability24h;
  const { value, warning } = availabilityValue(a, t);
  const health = useHealth(share);
  const status = share.liveModelHealthStatus ?? share.modelHealthStatus;
  const manual =
    health.state !== "unknown" &&
    (status?.source === "server_manual" ||
      status?.source === "router_connection_test");
  const tunnel = "reliability" in share ? share.reliability : share;
  const metrics = [
    [t("availability.modelRate"), percent(a?.modelSuccessRate)],
    [t("availability.verifiedRate"), percent(a?.verifiedRate)],
    [t("availability.coverageRate"), percent(a?.coverageRate)],
    [t("availability.gap"), a?.monitoringGapChecks ?? "—"],
    [t("availability.offlineSlot"), a?.routeUnavailableChecks ?? "—"],
    [
      t("availability.tunnelRate"),
      percent(tunnel.observedMinutes24h ? tunnel.onlineRate24h : null),
    ],
    [t("availability.minutes"), tunnel.observedMinutes24h ?? 0],
    [t("availability.tunnelCoverage"), percent(tunnel.observationCoverage24h)],
  ];
  return (
    <Modal.Backdrop isOpen onOpenChange={onOpenChange}>
      <Modal.Container placement="center">
        <Modal.Dialog className="max-h-[90dvh] w-[min(42rem,94vw)] max-w-none">
          <Modal.CloseTrigger />
          <Modal.Header>
            <Modal.Heading>{t("availability.title")}</Modal.Heading>
          </Modal.Header>
          <Modal.Body className="min-h-0 overflow-y-auto pb-0">
            <div className="grid min-w-0 grid-cols-1 gap-3 text-sm">
              <div>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                  <strong
                    className={`font-semibold tracking-tight tabular-nums ${value.endsWith("%") ? "text-4xl" : "text-xl"}`}
                  >
                    {value}
                  </strong>
                  <span
                    className={`rounded-md border px-2 py-1 text-xs font-medium ${health.className}`}
                    title={health.title}
                  >
                    {health.label}
                    {manual && " · " + t("availability.manual")}
                  </span>
                  {!!a?.consecutiveFailures && (
                    <span className="text-xs text-rose-700">
                      {t("availability.run", { count: a.consecutiveFailures })}
                    </span>
                  )}
                  {warning && (
                    <span className="text-xs text-amber-800">{warning}</span>
                  )}
                </div>
                {a?.probeApp && (
                  <p className="mt-2 break-all text-xs text-slate-600">
                    {a.probeApp} / {a.probeModel}
                  </p>
                )}
                {a?.mixedEpoch && (
                  <p className="mt-1 text-xs text-slate-600">
                    {t("availability.mixed")}
                  </p>
                )}
              </div>
              {data ? (
                <ShareAvailabilityStrip data={data} />
              ) : error ? (
                <div
                  role="alert"
                  className="flex flex-wrap items-center justify-between gap-2 text-sm text-amber-800"
                >
                  {t("availability.error")}
                  <Button variant="outline" onPress={retry}>
                    {t("common.retry")}
                  </Button>
                </div>
              ) : (
                <div
                  role="status"
                  className="grid min-h-44 place-items-center rounded-lg bg-slate-50 text-slate-600"
                >
                  {t("common.loading")}
                </div>
              )}
              <div className="flex items-center justify-between border-t border-slate-200 pt-1">
                {(["stats", "history"] as const).map((key) => (
                  <Button
                    key={key}
                    variant="ghost"
                    className="min-h-11 px-2 text-sm text-slate-700 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                    aria-expanded={expanded === key}
                    onPress={() => setExpanded(expanded === key ? null : key)}
                  >
                    {t(
                      key === "stats"
                        ? "availability.stats"
                        : "availability.history",
                    )}
                    <ChevronDown
                      size={15}
                      className={expanded === key ? "rotate-180" : ""}
                    />
                  </Button>
                ))}
              </div>
              {expanded === "stats" && (
                <>
                  <dl className="grid min-w-0 gap-x-6 gap-y-2 text-xs sm:grid-cols-2">
                    {metrics.map(([name, v]) => (
                      <div key={name} className="flex justify-between gap-2">
                        <dt className="text-slate-600">{name}</dt>
                        <dd className="font-medium tabular-nums">{v}</dd>
                      </div>
                    ))}
                  </dl>
                  <p className="text-xs leading-relaxed text-slate-600">
                    {t("availability.formula")}
                  </p>
                </>
              )}
              {expanded === "history" && (
                <>
                  <div className="flex flex-wrap gap-1">
                    {[30, 90, 365].map((n) => (
                      <Button
                        key={n}
                        variant="outline"
                        aria-pressed={days === n}
                        onPress={() => setDays(n)}
                        className="h-9 px-2 text-xs aria-pressed:bg-sky-100 aria-pressed:text-sky-800 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                      >
                        {t("availability.days", { days: n })}
                      </Button>
                    ))}
                  </div>
                  <ShareModelHealthHeatmap
                    key={days}
                    shareId={share.shareId}
                    days={days}
                  />
                </>
              )}
            </div>
          </Modal.Body>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
