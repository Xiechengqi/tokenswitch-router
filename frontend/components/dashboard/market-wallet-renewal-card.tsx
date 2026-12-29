"use client";

import { walletLifecycleKey, trialHours } from "@/lib/client-checkout";
import * as React from "react";
import Link from "next/link";
import { Button, Switch } from "@heroui/react";
import { Loader2, RefreshCw } from "lucide-react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { DetailRow } from "@/components/common/detail-rows";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DASHBOARD_ACCOUNT_WALLET_PATH } from "@/lib/dashboard-nav";
import { formatUsdMoney } from "@/lib/market-money";
import {
  getMarketWalletRenewal,
  updateMarketWalletRenewal,
  type MarketWalletRenewal,
} from "@/lib/market-wallet-api";

/** The auto-renew switch of a monthly rental, as one row of a `DetailRows` list. */
export function MarketWalletRenewalCard({
  contractId,
  onChanged,
  refreshKey,
}: {
  contractId: string;
  onChanged?: () => Promise<void> | void;
  refreshKey?: string;
}) {
  const { locale, t } = useLocaleText();
  const [contract, setContract] = React.useState<MarketWalletRenewal | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [attempt, setAttempt] = React.useState(0);
  const [ending, setEnding] = React.useState(false);

  const contractIdRef = React.useRef(contractId);
  React.useEffect(() => {
    let active = true;
    // A refresh of the same contract keeps the card. Switching contracts does not.
    if (contractIdRef.current !== contractId) {
      contractIdRef.current = contractId;
      setContract(null);
    }
    setError("");
    void getMarketWalletRenewal(contractId).then((value) => {
      if (active) setContract(value);
    }).catch((cause) => {
      if (active) setError(cause instanceof Error ? cause.message : String(cause));
    });
    return () => { active = false; };
  }, [contractId, attempt, refreshKey]);

  const toggle = async () => {
    if (!contract || busy) return;
    setBusy(true);
    setError("");
    try {
      const next = await updateMarketWalletRenewal(contractId, contract.renewalPolicy !== "automatic", contract.renewalPolicy, undefined, ending);
      setContract(next);
      await onChanged?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      setContract(null);
    } finally {
      setBusy(false);
      setEnding(false);
    }
  };

  const title = t("marketWallet.autoRenew");
  if (!contract) {
    return error ? (
      <DetailRow icon={RefreshCw} title={title} hint={<span role="alert" className="text-rose-800">{error}</span>}
        action={<Button size="sm" variant="outline" className="h-9" onPress={() => setAttempt((value) => value + 1)}>{t("common.retry")}</Button>} />
    ) : (
      <DetailRow icon={RefreshCw} title={title} hint={t("common.loading")}
        action={<Loader2 aria-hidden className="size-4 animate-spin text-slate-400 motion-reduce:animate-none" />} />
    );
  }

  if (contract.cyclePriceMinor == null) return <DetailRow icon={RefreshCw} title={title} hint={t("clientMarket.price.stale")} />;
  const automatic = contract.renewalPolicy === "automatic";
  // Switching off a paused Client deletes its workspace at once, so ask first.
  const endsNow = contract.productKind === "client_host" && contract.status === "suspended";
  const canChange = contract.status === "trialing" || contract.status === "active"
    || (contract.status === "suspended" && automatic);
  const date = contract.periodEnd && Number.isFinite(Date.parse(contract.periodEnd))
    ? new Intl.DateTimeFormat(locale, { month: "short", day: "numeric" }).format(new Date(contract.periodEnd))
    : null;
  const price = formatUsdMoney(contract.cyclePriceMinor, locale);
  const hint = contract.status === "active" && date
    ? t(automatic ? "marketWallet.renewal.chargeOn" : "marketWallet.renewal.endsOn", { date, price })
    : contract.status === "trialing" || contract.status === "active"
      ? `${price} / ${t("market.month")} · ${t(automatic ? "marketWallet.renewal.auto" : "marketWallet.renewal.manual")}`
      : t(walletLifecycleKey(contract), { hours: trialHours(contract.trialSecondsRemaining, locale), date: date || "—" });
  return (
    <DetailRow
      data-no-card-open
      icon={RefreshCw}
      title={title}
      hint={<>{hint} · <Link className="font-medium text-primary hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring" href={DASHBOARD_ACCOUNT_WALLET_PATH}>{t("marketWallet.renewal.wallet")}</Link></>}
      action={canChange ? (
        <Switch aria-label={title} isSelected={automatic} isDisabled={busy} onChange={() => endsNow ? setEnding(true) : void toggle()}
          className="min-h-9 [--switch-control-bg-checked-hover:rgb(4_120_87)] [--switch-control-bg-checked:rgb(5_150_105)]">
          <Switch.Control><Switch.Thumb /></Switch.Control>
        </Switch>
      ) : null}
    >
      {error ? <p role="alert" className="text-xs text-rose-800">{error}</p> : null}
      <ConfirmAlertDialog open={ending} tone="danger" busy={busy}
        title={t("clientMarket.price.endTitle")} description={t("clientMarket.price.endHint")}
        confirmLabel={t("clientMarket.price.endNow")} cancelLabel={t("common.cancel")}
        onOpenChange={setEnding} onConfirm={() => void toggle()} />
    </DetailRow>
  );
}
