"use client";

import * as React from "react";
import { Button, toast } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { updateMarketWalletRenewal } from "@/lib/market-wallet-api";
import { MoveHint } from "./workspace-move";
import { downloadWorkspaceBackup, leaseExpiryTime, onlineMarketError, type OnlineLease } from "@/lib/online-client-market";

type Lease = Pick<OnlineLease, "leaseId" | "contractId" | "contractStatus" | "endingAt" | "reclaimEffectiveAt">;

export function LeaseExpiry({ lease, continueTrial, onChanged, drawer, moved, hint = true }: {
  moved?: boolean;
  hint?: boolean;
  lease: Lease;
  continueTrial?: () => void;
  onChanged: () => void;
  drawer?: boolean;
}) {
  const { locale, t } = useLocaleText();
  const [busy, setBusy] = React.useState<"renew" | "backup" | null>(null);
  const renew = React.useRef<HTMLButtonElement>(null);
  const backup = React.useRef<HTMLButtonElement>(null);
  const { leaseId, endingAt, contractId, contractStatus, reclaimEffectiveAt } = lease;
  const when = leaseExpiryTime(endingAt, locale);
  // A link may focus a control, but only a user gesture can change billing or export data.
  React.useEffect(() => {
    if (!drawer) return;
    const action = new URLSearchParams(location.search).get("leaseAction");
    if (action === "renew") renew.current?.focus();
    if (action === "backup") backup.current?.focus();
  }, [drawer, leaseId]);
  if (!when) return null;

  async function run(action: "renew" | "backup") {
    if (busy) return;
    setBusy(action);
    try {
      if (action === "backup") await downloadWorkspaceBackup(leaseId);
      else if (contractId) {
        await updateMarketWalletRenewal(contractId, true, "manual");
        toast.success(t("lease.renewOn"));
        onChanged();
      }
    } catch (error) {
      toast.danger(action === "backup" ? t("clientMarket.expiry.backupFailed") : onlineMarketError(error, t));
    } finally {
      setBusy(null);
    }
  }
  const button = "h-9 max-w-full text-xs focus-visible:outline-offset-[-2px]";
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border border-amber-300 bg-amber-50 px-2.5 py-2 text-xs text-amber-950">
      <p role="status" className="min-w-0 basis-full font-medium leading-5 sm:grow sm:basis-auto">{t("clientMarket.expiry.warning", { when })}</p>
      {!reclaimEffectiveAt && contractId && (continueTrial || contractStatus === "active") && (
        <Button ref={renew} size="sm" variant={drawer ? "primary" : "outline"} className={button} isDisabled={!!busy} isPending={busy === "renew"}
          onPress={continueTrial ?? (() => void run("renew"))}>
          {t(continueTrial ? "clientMarket.afterTrial.continueTitle" : "clientMarket.expiry.renew")}
        </Button>
      )}
      {!moved && <Button ref={backup} size="sm" variant="outline" className={button} isDisabled={!!busy} isPending={busy === "backup"}
        onPress={() => void run("backup")}>{t("clientMarket.expiry.backup")}</Button>}
      {!moved && hint && <MoveHint />}
    </div>
  );
}
