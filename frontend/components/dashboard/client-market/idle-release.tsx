"use client";

import { Button, toast } from "@heroui/react";
import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { keepOnlineLease, onlineMarketError, type OnlineLease } from "@/lib/online-client-market";

type Lease = Pick<OnlineLease, "idle" | "leaseId" | "reclaimEffectiveAt" | "reclaimMode">;

export function IdleRelease({ lease, onChanged }: { lease: Lease; onChanged: () => void }) {
  const { locale, t } = useLocaleText();
  const [busy, setBusy] = React.useState(false);
  const [kept, setKept] = React.useState<number>();
  const { idle, reclaimEffectiveAt: at } = lease;
  if (!at || lease.reclaimMode !== "idle" || kept === at) {
    return idle ? <p className="text-xs text-slate-600">{t("clientMarket.idle.rule", { days: idle.days })}</p> : null;
  }
  const date = new Date(at * 1000).toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" });
  async function keep() {
    if (busy) return;
    setBusy(true);
    try {
      await keepOnlineLease(lease.leaseId);
      setKept(at ?? undefined);
      toast.success(t("clientMarket.idle.kept"));
    } catch (error) {
      toast.danger(onlineMarketError(error, t));
    } finally {
      setBusy(false);
      onChanged();
    }
  }
  return (
    <div role="status" className="flex min-w-0 flex-wrap items-center gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-950">
      <p className="min-w-0 flex-1 basis-48 break-words">{idle
        ? t("clientMarket.idle.warning", { days: idle.elapsedDays, date })
        : t("clientMarket.idle.scheduled", { date })}</p>
      <Button size="sm" variant="primary" className="h-9 shrink-0 focus-visible:outline-offset-[-2px]"
        isDisabled={busy} isPending={busy} onPress={() => void keep()}>{t("clientMarket.idle.keep")}</Button>
    </div>
  );
}
