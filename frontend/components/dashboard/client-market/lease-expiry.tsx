"use client";

import * as React from "react";
import { Button, toast } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ConfirmAlertDialog, preloadConfirm } from "@/components/common/lazy-confirm-dialog";
import { preloadOnIntent } from "@/components/common/lazy-module";
import { preloadAfterTrial } from "./lazy-dialogs";
import { DASHBOARD_ACCOUNT_WALLET_PATH } from "@/lib/dashboard-nav";
import { formatUsdMoney } from "@/lib/market-money";
import { formatUnitsCentsDown, formatUnitsCentsUp } from "@/lib/market-wallet-money";
import { priceDate, priceLine, walletGap } from "./price-changes";
import { getMarketWallet, type MarketWallet, updateMarketWalletRenewal } from "@/lib/market-wallet-api";
import { MoveHint } from "./workspace-move";
import { downloadWorkspaceBackup, leaseExpiryTime, onlineMarketError, type OnlineLease } from "@/lib/online-client-market";

type Lease = Pick<OnlineLease, "leaseId" | "contractId" | "contractStatus" | "suspensionEndsAt" | "endingAt" | "reclaimEffectiveAt" | "reclaimMode">
  & Partial<Pick<OnlineLease, "cyclePriceMinor" | "autoRenew" | "priceChange" | "paidThrough" | "nextPriceMinor">>;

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
  const [review, setReview] = React.useState(false);
  const [wallet, setWallet] = React.useState<MarketWallet | null>();
  const renew = React.useRef<HTMLButtonElement>(null);
  const backup = React.useRef<HTMLButtonElement>(null);
  const { leaseId, endingAt, contractId, contractStatus, suspensionEndsAt, reclaimEffectiveAt } = lease;
  const when = leaseExpiryTime(endingAt, locale);
  const { priceChange: change, cyclePriceMinor: current = 0, autoRenew } = lease;
  const waiting = change && change.priceMinor > current && change.agreedAt == null;
  const ready = contractStatus === "active";
  const deferred = change && lease.nextPriceMinor === current && lease.paidThrough;
  const label = t(!autoRenew ? "clientMarket.price.enable" : "clientMarket.price.agree");
  React.useEffect(() => {
    if (!review) return;
    const controller = new AbortController();
    setWallet(undefined);
    void getMarketWallet(controller.signal).then(setWallet).catch(() => {
      if (!controller.signal.aborted) setWallet(null);
    });
    return () => controller.abort();
  }, [review]);
  // A link may focus a control, but only a user gesture can change billing or export data.
  React.useEffect(() => {
    if (!drawer) return;
    const action = new URLSearchParams(location.search).get("leaseAction");
    if (action === "renew") renew.current?.focus();
    if (action === "backup") backup.current?.focus();
  }, [drawer, leaseId]);
  if (lease.reclaimMode === "idle" || (!when && !change && !suspensionEndsAt)) return null;
  const gap = wallet && change ? walletGap(wallet.availableUnits, wallet.committedUnits ?? "0",
    change.priceMinor + (deferred ? current : 0)) : 0n;

  async function run(action: "renew" | "backup", enable = true) {
    if (busy) return;
    setBusy(action);
    try {
      if (action === "backup") await downloadWorkspaceBackup(leaseId);
      else if (contractId) {
        await updateMarketWalletRenewal(contractId, enable, autoRenew ? "automatic" : "manual",
          change ? { version: change.version, priceMinor: change.priceMinor } : undefined);
        setReview(false);
        toast.success(t(enable ? "lease.renewOn" : "clientMarket.price.stopped"));
        onChanged();
      }
    } catch (error) {
      if (action === "renew") {
        setReview(false);
        onChanged();
      }
      toast.danger(action === "backup" ? t("clientMarket.expiry.backupFailed") : onlineMarketError(error, t));
    } finally {
      setBusy(null);
    }
  }
  const button = "h-9 max-w-full text-xs focus-visible:outline-offset-[-2px]";
  return (
    <div className={`flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border px-2.5 py-2 text-xs leading-5 ${waiting || when || !ready
      ? "border-amber-300 bg-amber-50 text-amber-950" : "border-slate-300 bg-slate-50 text-slate-800"}`}>
      {suspensionEndsAt && <>
        <p role="status" className="min-w-0 basis-full font-medium leading-5 sm:grow sm:basis-auto">
          {t("clientMarket.price.paused", { date: priceDate(suspensionEndsAt, locale) })}
        </p>
        <Button size="sm" variant="primary" className={button}
          onPress={() => window.location.assign(DASHBOARD_ACCOUNT_WALLET_PATH)}>{t("clientMarket.price.topup")}</Button>
      </>}
      {change && <>
        <p role="status" className="min-w-0 basis-full font-medium leading-5">
          {priceLine("buyer", current, change, locale, t)}
        </p>
        {ready && (!autoRenew && endingAt ? <p className="basis-full">{t("clientMarket.price.ends", { date: priceDate(endingAt, locale) })}</p>
          : waiting && <p className="basis-full">{t("clientMarket.price.warning")}</p>)}
        {ready && (waiting || !autoRenew) && <Button ref={renew} size="sm" variant="primary" className={button}
          isDisabled={!!busy} {...preloadOnIntent(preloadConfirm)} onPress={() => setReview(true)}>{label}</Button>}
        {ready && autoRenew && (drawer || change.agreedAt != null) &&
          <Button size="sm" variant="outline" className={button} isDisabled={!!busy}
            onPress={() => void run("renew", false)}>{t("marketWallet.renewal.stop")}</Button>}
        {review && <ConfirmAlertDialog open title={label} confirmLabel={label} cancelLabel={t("common.cancel")}
          busy={!!busy} confirmDisabled={!wallet} onOpenChange={setReview} onConfirm={() => void run("renew")}
          description={<div className="grid min-w-0 gap-2">
            {deferred && <p>{t("marketWallet.renewal.chargeOn", { date: priceDate(deferred, locale), price: formatUsdMoney(current, locale) })}</p>}
            <p>{t("clientMarket.price.charge", { date: priceDate(change.effectiveAt, locale), price: formatUsdMoney(change.priceMinor, locale) })}</p>
            <p role="status">{wallet === undefined ? t("common.loading") : !wallet ? t("clientMarket.price.balanceFailed")
              : t(gap > 0n ? "clientMarket.checkout.fundingShort" : "clientMarket.price.enough", {
                balance: formatUnitsCentsDown(wallet.availableUnits, "$", locale),
                missing: formatUnitsCentsUp(gap.toString(), "$", locale),
              })}</p>
          </div>} />}
      </>}
      {when && !waiting && <p role="status" className="min-w-0 basis-full font-medium leading-5 sm:grow sm:basis-auto">{t("clientMarket.expiry.warning", { when })}</p>}
      {!change && !reclaimEffectiveAt && contractId && (continueTrial || contractStatus === "active") && (
        <Button ref={renew} size="sm" variant={drawer ? "primary" : "outline"} className={button} isDisabled={!!busy} isPending={busy === "renew"}
          {...preloadOnIntent(continueTrial && preloadAfterTrial)} onPress={continueTrial ?? (() => void run("renew"))}>
          {t(continueTrial ? "clientMarket.afterTrial.continueTitle" : "clientMarket.expiry.renew")}
        </Button>
      )}
      {!suspensionEndsAt && !moved && (waiting || when || !autoRenew) && <Button ref={backup} size="sm" variant="outline" className={button} isDisabled={!!busy} isPending={busy === "backup"}
        onPress={() => void run("backup")}>{t("clientMarket.expiry.backup")}</Button>}
      {!suspensionEndsAt && !moved && hint && (waiting || when || !autoRenew) && <MoveHint />}
    </div>
  );
}
