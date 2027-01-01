"use client";

import * as React from "react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { Info } from "lucide-react";
import { cn } from "@/lib/utils";

const [MetricDetails, preloadDetails] = lazyModule(
  async () => (await import("./share-metric-details")).MetricDetails,
  { regions: ["clients", "market"] },
);

/** The clickable metric on a Share card: label, ⓘ and value, one button. */
export const SHARE_METRIC_TRIGGER_CLASS =
  "flex max-w-full cursor-pointer flex-wrap gap-x-1 rounded text-left text-[11px] hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

/** A Share card metric whose details open in a dialog instead of taking card space. */
export function ShareMetricDialog({ label, value, openLabel, heading, children }: {
  label: string;
  value: React.ReactNode;
  /** Tooltip of the button, e.g. "View usage details". */
  openLabel: string;
  heading: string;
  children: React.ReactNode;
}) {
  const [open, setOpen] = React.useState(false);
  return (
    // Clicks inside the dialog bubble through React to the card; keep them here.
    <div className="min-w-0" data-no-row-drawer onClick={(event) => event.stopPropagation()}>
      <button
        type="button"
        aria-haspopup="dialog"
        title={openLabel}
        {...preloadOnIntent(preloadDetails)}
        onClick={() => setOpen(true)}
        className={cn(SHARE_METRIC_TRIGGER_CLASS, "flex-col items-start")}
      >
        <span className="inline-flex items-center gap-1 text-muted-foreground">
          {label}
          <Info size={11} aria-hidden />
        </span>
        <strong className="tabular-nums text-foreground">{value}</strong>
      </button>
      {open ? (
        <MetricDetails heading={heading} setOpen={setOpen}>{children}</MetricDetails>
      ) : null}
    </div>
  );
}

export function ShareMetricRow({ label, value }: { label: string; value: React.ReactNode }) {
  return (
    <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3">
      <span className="text-muted-foreground">{label}</span>
      <strong className="tabular-nums font-semibold">{value}</strong>
    </div>
  );
}
