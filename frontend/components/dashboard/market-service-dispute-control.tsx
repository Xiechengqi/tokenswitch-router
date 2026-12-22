"use client";

/* Hallmark · component: service dispute request · genre: modern-minimal · theme: existing Router system
 * states: default · hover · focus · active · disabled · loading · error · success
 * contrast: inherited Router tokens · pre-emit critique: P4 H5 E4 S5 R5 V4
 */

import * as React from "react";
import { Button } from "@heroui/react";
import { MessageSquareWarning } from "lucide-react";
import { DetailDisclosure, DetailRow } from "@/components/common/detail-rows";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { openMarketServiceDispute } from "@/lib/market-wallet-api";

const REASONS = ["service_unavailable", "billing_incorrect", "service_quality"] as const;

/** One row of a `DetailRows` list. */
export function MarketServiceDisputeControl({ contractId, initiallyOpen, onChanged }: {
  contractId?: string;
  initiallyOpen?: boolean;
  onChanged?: () => Promise<void> | void;
}) {
  const { t } = useLocaleText();
  const [reason, setReason] = React.useState<(typeof REASONS)[number]>(REASONS[0]);
  const [opened, setOpened] = React.useState(!!initiallyOpen);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");

  React.useEffect(() => { setOpened(!!initiallyOpen); }, [contractId, initiallyOpen]);
  if (!contractId) return null;
  if (opened) return <DetailRow icon={MessageSquareWarning} title={t("marketWallet.reportServiceIssue")}
    hint={<span role="status" className="font-medium text-amber-800">{t("marketWallet.disputeOpen")}</span>} />;

  const submit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await openMarketServiceDispute(contractId, reason);
      setOpened(true);
      await onChanged?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  return <DetailDisclosure icon={MessageSquareWarning} title={t("marketWallet.reportServiceIssue")}>
    <form className="grid gap-3 text-xs" onSubmit={(event) => void submit(event)}>
      <div className="grid gap-1">
        <span>{t("marketWallet.disputeReason")}</span>
        <CompactSelect ariaLabel={t("marketWallet.disputeReason")} className="w-full" triggerClassName="h-9" value={reason} onChange={value => setReason(value as (typeof REASONS)[number])}
          options={REASONS.map(value => ({ value, label: t(`marketWallet.disputeReason.${value}`) }))} />
      </div>
      <p className="leading-4 text-slate-600">{t("marketWallet.disputeHelp")}</p>
      {error ? <p role="alert" className="text-rose-800">{error}</p> : null}
      <Button type="submit" size="sm" variant="outline" isDisabled={busy} className="h-9 justify-self-end whitespace-nowrap">
        {busy ? t("common.loading") : t("marketWallet.submitDispute")}
      </Button>
    </form>
  </DetailDisclosure>;
}
