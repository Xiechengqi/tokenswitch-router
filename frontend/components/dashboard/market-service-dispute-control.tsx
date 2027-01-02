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
import { DisputeNoteField } from "@/components/market/service-dispute";
import { DASHBOARD_ACCOUNT_WALLET_PATH, WALLET_DISPUTES_ID } from "@/lib/dashboard-nav";
import { openMarketServiceDispute } from "@/lib/market-wallet-api";
import { moneyErrorText } from "@/lib/money-errors";
import { disputeReasons, validDisputeNote } from "@/lib/service-dispute";

/** One row of a `DetailRows` list. */
export function MarketServiceDisputeControl({ contractId, initiallyOpen, onChanged }: {
  contractId?: string;
  initiallyOpen?: boolean;
  onChanged?: () => Promise<void> | void;
}) {
  const { t } = useLocaleText();
  const [reason, setReason] = React.useState<string>(disputeReasons[0]);
  const [note, setNote] = React.useState("");
  const [opened, setOpened] = React.useState(!!initiallyOpen);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");

  React.useEffect(() => { setOpened(!!initiallyOpen); }, [contractId, initiallyOpen]);
  React.useEffect(() => { setNote(""); setError(""); setReason(disputeReasons[0]); }, [contractId]);
  if (!contractId) return null;
  if (opened) return <DetailRow icon={MessageSquareWarning} title={t("marketWallet.reportServiceIssue")}
    hint={<span role="status" className="font-medium text-amber-800">{t("marketWallet.disputeOpen")}</span>}
    action={<a href={`${DASHBOARD_ACCOUNT_WALLET_PATH}#${WALLET_DISPUTES_ID}`}
      className="inline-flex h-9 items-center rounded text-xs font-medium text-accent underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
      {t("marketWallet.disputes.viewStatus")}
    </a>} />;

  const submit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy || !validDisputeNote(note)) return;
    setBusy(true);
    setError("");
    try {
      await openMarketServiceDispute(contractId, reason, note.trim());
      setNote("");
      setOpened(true);
      await onChanged?.();
    } catch (cause) {
      setError(moneyErrorText(cause, t));
    } finally {
      setBusy(false);
    }
  };

  return <DetailDisclosure icon={MessageSquareWarning} title={t("marketWallet.reportServiceIssue")}>
    <form className="grid min-w-0 gap-3 text-xs" onSubmit={(event) => void submit(event)}>
      <div className="grid min-w-0 gap-1">
        <span>{t("marketWallet.disputeReason")}</span>
        <CompactSelect ariaLabel={t("marketWallet.disputeReason")} className="w-full" triggerClassName="h-9 border-input focus-visible:outline-offset-[-2px]" value={reason} onChange={setReason} disabled={busy}
          options={disputeReasons.map(value => ({ value, label: t(`marketWallet.disputeReason.${value}`) }))} />
      </div>
      <DisputeNoteField side="buyer" value={note} onChange={setNote} disabled={busy} />
      <p className="leading-4 text-slate-600">{t("marketWallet.disputeHelp")}</p>
      {error ? <p role="alert" className="text-rose-800">{error}</p> : null}
      <Button type="submit" size="sm" variant="outline" isDisabled={busy || !validDisputeNote(note)} className="h-9 justify-self-end whitespace-nowrap">
        {busy ? t("common.loading") : t("marketWallet.submitDispute")}
      </Button>
    </form>
  </DetailDisclosure>;
}
