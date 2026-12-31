"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { Bell } from "lucide-react";
import { useWords } from "@/components/market/token/common";
import { sameAlertCriteria, type AlertMarket } from "./messages";
import { useMarketAlerts } from "./use-market-alerts";
import type { AlertTextNames } from "./messages";

const [AlertsDialog, preloadAlerts] = lazyModule(
  async () => (await import("./alerts-dialog")).AlertsDialog,
  { regions: ["market"] },
);

/**
 * The toolbar bell: only while the user actually waits for something here.
 * A notified entry the user re-armed disappears behind its active successor,
 * so one condition never lists twice.
 */
export function MyAlerts({
  market,
  alerts,
  names,
  compact,
}: {
  market: AlertMarket;
  alerts: ReturnType<typeof useMarketAlerts>;
  names?: AlertTextNames;
  compact?: boolean;
}) {
  const w = useWords();
  const [open, setOpen] = React.useState(false);
  const [busy, setBusy] = React.useState("");
  const [failed, setFailed] = React.useState(false);
  const now = Date.now();

  // A notified row with a newer active twin is the "remind me again" that
  // already happened; only the latest row of one condition shows.
  const items = React.useMemo(
    () => alerts.items.filter(
      (item) => item.status === "active"
        || !alerts.items.some(
          (other) => other.status === "active" && other.id !== item.id && sameAlertCriteria(market, other.criteria, item.criteria),
        ),
    ),
    [alerts.items, market],
  );

  if (!alerts.authed || !alerts.items.length) return null;

  const act = async (id: string, action: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(id);
    setFailed(false);
    try {
      const ok = await action();
      if (ok === false) setFailed(true);
    } finally {
      setBusy("");
    }
  };

  const label = w(`我的提醒 ${items.length}`, `My alerts ${items.length}`);
  return (
    <>
      <Button size="sm" variant="outline" className={compact ? "h-9 shrink-0 max-lg:gap-1 max-lg:px-2" : "h-9"} {...preloadOnIntent(preloadAlerts)} onPress={() => setOpen(true)}>
        <Bell aria-hidden className="size-4" />
        {compact ? <>
          <span className="max-lg:sr-only">{label}</span>
          <span aria-hidden className="text-xs tabular-nums lg:hidden">{items.length}</span>
        </> : label}
      </Button>
      {open && <AlertsDialog {...{ market, alerts, names, items, busy, failed, now, act, setOpen }} />}
    </>
  );
}
