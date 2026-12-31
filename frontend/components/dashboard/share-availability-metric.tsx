"use client";

import * as React from "react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { Info } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type {
  ShareAvailability,
  ShareMarketListing,
  ShareView,
} from "@/lib/types";
import { shareAccountHealthPresentation } from "@/lib/share-health";
import { SHARE_METRIC_TRIGGER_CLASS } from "./share-metric-dialog";

const [AvailabilityDialog, preloadAvailability] = lazyModule(
  async () => (await import("./share-availability-dialog")).AvailabilityDialog,
  { regions: ["clients", "market"] },
);

export const percent = (rate?: number | null) =>
  rate == null ? "—" : `${rate.toFixed(1)}%`;

type Share = ShareView | ShareMarketListing;
type Translate = ReturnType<typeof useLocaleText>["t"];

export function availabilityValue(a: ShareAvailability | undefined, t: Translate) {
  const n = a?.observedChecks ?? 0;
  const coverage = a?.coverageRate ?? 0;
  if (!n)
    return {
      value: "—",
      warning:
        a && !a.expectedChecks
          ? t("availability.waiting")
          : t("availability.insufficient"),
    };
  if (n < 6)
    return {
      value: t("availability.monitoring", {
        count: a?.successfulChecks + "/" + n,
      }),
      warning: null,
    };
  if (coverage < 60)
    return { value: "—", warning: t("availability.insufficient") };
  return {
    value: percent(a?.rate),
    warning:
      coverage < 90
        ? t("availability.low")
        : n < 24
          ? t("availability.few")
          : null,
  };
}

export function useHealth(share: Share) {
  const { locale } = useLocaleText();
  const status = share.liveModelHealthStatus ?? share.modelHealthStatus;
  const app = status?.appType;
  const fingerprint =
    "appRuntimes" in share &&
    (app === "codex" || app === "claude" || app === "gemini")
      ? share.appRuntimes?.[app]?.modelProbe?.healthFingerprint
      : undefined;
  const health = shareAccountHealthPresentation(status, fingerprint, locale);
  return health;
}

export function ShareAvailabilityMetric({
  share,
  inline = false,
}: {
  share: ShareView | ShareMarketListing;
  inline?: boolean;
}) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const a = share.availability24h;
  const unavailable = useHealth(share).state === "unavailable";
  const label = t("availability.title");
  const { value, warning } = availabilityValue(a, t);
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
        title={t("availability.open")}
        {...preloadOnIntent(preloadAvailability)}
        onClick={() => setOpen(true)}
        className={`${SHARE_METRIC_TRIGGER_CLASS} ${inline ? "items-center" : "flex-col items-start"}`}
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
        <AvailabilityDialog
          key={share.shareId}
          share={share}
          onOpenChange={setOpen}
        />
      )}
    </div>
  );
}
