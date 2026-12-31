"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { Bell } from "lucide-react";
import { useWords } from "@/components/market/token/common";
import { alertCriteriaText, sameAlertCriteria, type AlertMarket } from "./messages";
import { useMarketAlerts } from "./use-market-alerts";
import type { AlertTextNames } from "./messages";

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
      <Button size="sm" variant="outline" className={compact ? "h-9 shrink-0 max-lg:gap-1 max-lg:px-2" : "h-9"} onPress={() => setOpen(true)}>
        <Bell aria-hidden className="size-4" />
        {compact ? <>
          <span className="max-lg:sr-only">{label}</span>
          <span aria-hidden className="text-xs tabular-nums lg:hidden">{items.length}</span>
        </> : label}
      </Button>
      <Modal.Backdrop isOpen={open} onOpenChange={setOpen}>
        <Modal.Container placement="center">
          <Modal.Dialog className="w-full max-w-lg rounded-xl border border-slate-200 bg-white shadow-xl">
            <Modal.CloseTrigger />
            <Modal.Header>
              <Modal.Heading>{w("我的到货提醒", "My stock alerts")}</Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid max-h-[65vh] gap-3 overflow-y-auto text-sm">
              <p className="text-xs text-slate-500">
                {w("有货时通知一次，不预留，先到先得。每个提醒 30 天后自动过期。", "Notified once when in stock; nothing is reserved, first come first served. Every alert expires after 30 days.")}
              </p>
              {failed ? (
                <p role="alert" className="text-xs font-medium text-rose-700">
                  {w("操作失败，请重试", "That did not work; please try again")}
                </p>
              ) : null}
              <ul className="grid gap-2">
                {items.map((item) => {
                  const days = Math.max(0, Math.ceil((item.expiresMs - now) / 86_400_000));
                  return (
                    <li key={item.id} className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-input px-3 py-2">
                      <span className="min-w-0">
                        <span className="block truncate font-medium text-slate-900">
                          {alertCriteriaText(market, item.criteria, w, names)}
                        </span>
                        <span className="text-xs text-slate-500">
                          {item.status === "notified"
                            ? w("已通知", "Notified")
                            : w(`还剩 ${days} 天`, `${days} days left`)}
                        </span>
                        {alerts.justAvailable(item.criteria) ? (
                          <span role="status" className="block text-xs font-medium text-emerald-700">
                            {w("现在就有货——去目录看看", "In stock right now — check the catalog")}
                          </span>
                        ) : null}
                      </span>
                      <span className="flex shrink-0 items-center gap-1.5">
                        {item.status === "notified" ? (
                          <Button
                            size="sm"
                            variant="outline"
                            className="h-9"
                            isDisabled={busy === item.id}
                            onPress={() => void act(item.id, async () => {
                              const result = await alerts.create(item.criteria);
                              if (result === "limit" || result === "error") return false;
                              return true;
                            })}
                          >
                            {w("再提醒我", "Remind me again")}
                          </Button>
                        ) : null}
                        <Button
                          size="sm"
                          variant="ghost"
                          className="h-9"
                          isDisabled={busy === item.id}
                          onPress={() => void act(item.id, () => alerts.cancel(item.id))}
                        >
                          {w("取消", "Cancel")}
                        </Button>
                      </span>
                    </li>
                  );
                })}
              </ul>
            </Modal.Body>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </>
  );
}
