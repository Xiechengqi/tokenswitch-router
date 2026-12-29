"use client";

/* The wallet and finance desk share this authenticated payment preview. */

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { ArrowUpRight, Loader2 } from "lucide-react";
import { ApiError } from "@/lib/api";
import { chainComparison, chainDecision, validChainRefundReference } from "@/lib/dujiaopay-review";
import { chainTransactionUrl } from "@/lib/market-explorer";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  MARKET_PAYMENT_TOKEN_IDS,
  cancelMarketFinanceTopup,
  manualCreditMarketFinanceTopup,
  type ChainDecision,
  reverseMarketFinanceTopup,
  validMarketReasonCode,
  type MarketFinanceTopup,
  type MarketTopupManualCreditResult,
  type MarketTopupReverseResult,
} from "@/lib/market-wallet-api";
import { formatMinorUsd, parseNonNegativeUsdMinor } from "@/lib/market-wallet-money";
import { reversalForm } from "@/lib/topup-reversal";
import { paymentTokenLabel } from "@/lib/market-payment-tokens";
import { OWNER_DIALOG_CLASS, OwnerField, ownerErrorText } from "@/components/settings/market-finance-shared";

export type TopupOwnerAction = "credit" | "reverse";

const EVIDENCE = /^[A-Za-z0-9_.:-]{8,128}$/;

export function MarketFinanceTopupOwnerActionDialog({ action, topup, onClose, onDone, allowCancel }: {
  allowCancel?: boolean;
  action: TopupOwnerAction | null;
  topup: MarketFinanceTopup | null;
  onClose: () => void;
  onDone: (message: string) => Promise<unknown>;
}) {
  const { t } = useLocaleText();
  const [txHash, setTxHash] = React.useState("");
  const [tokenId, setTokenId] = React.useState("");
  const [evidence, setEvidence] = React.useState("");
  const [reason, setReason] = React.useState("");
  const [amount, setAmount] = React.useState("");
  const [refundConfirmed, setRefundConfirmed] = React.useState(false);
  const reversal = topup && reversalForm(topup, refundConfirmed);
  const [creditPreview, setCreditPreview] = React.useState<MarketTopupManualCreditResult | null>(null);
  const [decision, setDecision] = React.useState<ChainDecision>("credit_received");
  const [reference, setReference] = React.useState("");
  const chain = creditPreview?.kind === "chain" ? creditPreview : null;
  const blockedReason = chain && chainDecision(chain).reason;
  const returning = !!chain && decision === "refund";
  const canConfirm = !chain || (returning ? validChainRefundReference(reference)
    : !chain.blocked && (decision !== "credit" || chain.canCreditOrder));
  const [reversePreview, setReversePreview] = React.useState<MarketTopupReverseResult | null>(null);
  const [previewFingerprint, setPreviewFingerprint] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const open = !!action && !!topup;

  React.useEffect(() => {
    if (!open) return;
    const report = topup?.paymentReport;
    setTxHash(action === "credit" && report && !report.result ? report.reference : "");
    setTokenId(""); setEvidence(""); setReason(action === "reverse" ? "external_refund" : "");
    setRefundConfirmed(false);
    setAmount(topup ? (reversalForm(topup).remaining / 100).toFixed(2) : "");
    setCreditPreview(null); setReversePreview(null); setPreviewFingerprint(""); setError(""); setNeedsHash(false);
    setReference("");
    setAutoPreview(action === "credit");
  }, [open, action, topup]);

  const amountMinor = parseNonNegativeUsdMinor(amount);
  const amountValid = amountMinor != null && amountMinor > 0 && !!reversal && amountMinor <= reversal.remaining;
  const txValid = !txHash.trim() || /^[A-Za-z0-9x]{16,128}$/.test(txHash.trim());
  const credit = action === "credit";
  // Shown only after a preview without a hash fails: DujiaoPay recorded none.
  const [needsHash, setNeedsHash] = React.useState(false);
  const evidenceValid = EVIDENCE.test(evidence.trim());
  const reasonValid = validMarketReasonCode(reason);
  const fingerprint = [topup?.id, action, txHash.trim(), tokenId, evidence.trim(), reason.trim(), amountMinor, refundConfirmed].join("|");
  const inputsValid = credit ? txValid && (!needsHash || !!txHash.trim())
    : reversal?.canReverse && reversal.confirmed && evidenceValid && reasonValid && amountValid;
  const hasPreview = action === "credit" ? !!creditPreview : !!reversePreview;
  const previewCurrent = hasPreview && previewFingerprint === fingerprint;

  const [autoPreview, setAutoPreview] = React.useState(false);
  React.useEffect(() => {
    if (!autoPreview || !open) return;
    setAutoPreview(false);
    void run(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoPreview, open]);

  const run = async (dryRun: boolean) => {
    if (!topup || !action || busy || !inputsValid || (!dryRun && (!previewCurrent || !canConfirm))) return;
    setBusy(true);
    setError("");
    try {
      if (action === "credit") {
        const result = await manualCreditMarketFinanceTopup(topup.id, {
          expectedUpdatedAt: topup.updatedAt,
          expectedEvidence: dryRun ? undefined : creditPreview?.evidence,
          decision: !dryRun && chain ? decision : undefined,
          refundReference: !dryRun && returning ? reference : undefined,
          txHash: txHash.trim() || undefined,
          tokenId: tokenId || undefined,
          dryRun,
        });
        if (dryRun) {
          setCreditPreview(result);
          setPreviewFingerprint(fingerprint);
          setReference("");
          if (result.kind === "chain") {
            setDecision(chainDecision(result).decision);
            setNeedsHash(false);
          }
        } else {
          onClose();
          await onDone(t(returning ? "settings.marketFinance.topupRecovery.refundDone" : "settings.marketFinance.topupRecovery.creditDone"));
        }
      } else if (amountMinor != null) {
        const result = await reverseMarketFinanceTopup(topup.id, {
          amountMinor,
          refundConfirmed,
          evidenceReference: evidence.trim(),
          reasonCode: reason.trim(),
          dryRun,
          expectedWalletVersion: dryRun ? undefined : reversePreview?.walletVersion,
          expectedReversedMinor: dryRun ? undefined : reversePreview?.reversedMinor,
          expectedShortfallMinor: dryRun ? undefined : reversePreview?.shortfallMinor,
        });
        if (dryRun) { setReversePreview(result); setPreviewFingerprint(fingerprint); }
        else { onClose(); await onDone(t("settings.marketFinance.topupRecovery.reverseDone")); }
      }
    } catch (cause) {
      if (credit && dryRun && (topup.paymentReport || (!txHash.trim() && cause instanceof ApiError && cause.status === 400))) setNeedsHash(true);
      setCreditPreview(null);
      setReversePreview(null);
      setError(cause instanceof ApiError && cause.code === "MARKET_TOPUP_PREVIEW_CHANGED"
        ? t("settings.marketFinance.topupRecovery.previewChanged") : ownerErrorText(t, cause));
    } finally {
      setBusy(false);
    }
  };

  const cancelUnpaid = async () => {
    if (!topup || busy) return;
    setBusy(true);
    try {
      const result = await cancelMarketFinanceTopup(topup.id);
      await onDone(t(result.status === "review_required" ? "settings.marketFinance.topupRecovery.cancelReviewHeld" : "settings.marketFinance.topupRecovery.cancelDone"));
    } catch (cause) {
      setError(ownerErrorText(t, cause));
    } finally {
      setBusy(false);
    }
  };

  const explorer = creditPreview?.chain && creditPreview.txHash ? chainTransactionUrl(creditPreview.chain, creditPreview.txHash) : null;
  return (
    <Modal.Backdrop isOpen={open} onOpenChange={(next) => { if (!next && !busy) onClose(); }}>
      <Modal.Container placement="center">
        <Modal.Dialog className={OWNER_DIALOG_CLASS}>
          <Modal.CloseTrigger />
          <Modal.Header>
            <Modal.Heading>{t(action === "reverse" ? "settings.marketFinance.topupRecovery.reverseTitle" : "settings.marketFinance.topupRecovery.manualCreditTitle")}</Modal.Heading>
          </Modal.Header>
          <form onSubmit={(event) => { event.preventDefault(); if (!chain) void run(true); }}>
            <Modal.Body className="grid max-h-[65vh] gap-3 overflow-y-auto text-sm">
              {chain && <p className="break-words text-base font-semibold tabular-nums">{chainComparison(chain, t)}</p>}
              {creditPreview?.txHash && <div className="min-w-0 break-all font-mono text-xs">
                {explorer ? <a className="text-accent underline underline-offset-2 focus-visible:outline-offset-[-2px]" href={explorer} target="_blank" rel="noopener noreferrer">
                  {creditPreview.txHash}<ArrowUpRight className="ml-1 inline size-3" aria-hidden />
                </a> : creditPreview.txHash}
              </div>}
              {topup ? <p className="break-words text-xs text-slate-600">{formatMinorUsd(topup.amountMinor)} · {topup.userEmail || topup.userId} · <span className="break-all font-mono text-xs text-muted-foreground">{topup.merchantOrderId}</span></p> : null}
              <p className="text-xs text-muted-foreground">{t(action === "reverse" ? "settings.marketFinance.topupRecovery.reverseNote" : needsHash ? "settings.marketFinance.topupRecovery.needsHash" : "settings.marketFinance.topupRecovery.manualCreditNote")}</p>
              {credit ? (needsHash ? <>
                <OwnerField autoFocus label={t("settings.marketFinance.topupRecovery.txHash")} value={txHash} onChange={(event) => setTxHash(event.target.value)} invalid={!!txHash && !txValid} maxLength={128} inputClassName="h-9 font-mono text-xs" />
                <div className="grid gap-1">
                  <span className="font-medium">{t("settings.marketFinance.topupRecovery.tokenId")}</span>
                  <CompactSelect ariaLabel={t("settings.marketFinance.topupRecovery.tokenId")} className="w-full" triggerClassName="h-9" value={tokenId} onChange={setTokenId}
                    options={[{ value: "", label: t("settings.marketFinance.topupRecovery.tokenAuto") }, ...MARKET_PAYMENT_TOKEN_IDS.map(value => ({ value, label: paymentTokenLabel(value).label }))]} />
                </div>
              </> : null) : <>
                <p className="font-medium tabular-nums">{t("settings.marketFinance.topupRecovery.reverseTotals", {
                  reversed: formatMinorUsd(reversePreview?.reversedMinor ?? topup?.reversedMinor ?? 0),
                  remaining: formatMinorUsd(reversePreview?.remainingMinor ?? reversal?.remaining ?? 0),
                })}</p>
                <OwnerField inputClassName="h-9" autoFocus label={t("settings.marketFinance.topupRecovery.reverseAmount")} inputMode="decimal" value={amount} onChange={(event) => setAmount(event.target.value)} invalid={!!amount && !amountValid} />
                <OwnerField required label={t("settings.marketFinance.topupRecovery.evidence")} help={t("settings.marketFinance.topupRecovery.evidenceHelp")} value={evidence} onChange={(event) => setEvidence(event.target.value)} invalid={!!evidence && !evidenceValid} maxLength={128} inputClassName="h-9 font-mono text-xs" />
                <OwnerField label={t("settings.marketFinance.owner.reasonCode")} help={t("settings.marketFinance.owner.reasonCodeHelp")} value={reason} onChange={(event) => setReason(event.target.value)} invalid={!!reason && !reasonValid} maxLength={64} inputClassName="h-9 font-mono" />
                {(reversePreview?.refundRecorded ?? topup?.refundRecorded) ? <p className="text-xs text-slate-600">{t("settings.marketFinance.topupRecovery.refundRecorded")}</p>
                  : <label className="flex min-h-9 items-center gap-2 rounded-lg border border-input px-3 py-1">
                    <input type="checkbox" required className="size-4 shrink-0" checked={refundConfirmed}
                      onChange={event => setRefundConfirmed(event.target.checked)} />
                    {t(topup?.gatewayKind === "binance_pay" ? "settings.marketFinance.topupRecovery.confirmBinanceRefund" : "settings.marketFinance.topupRecovery.confirmChainRefund")}
                  </label>}
              </>}
              {chain && <>
                <fieldset className="grid gap-2" disabled={busy}>
                  {(["credit_received", "credit", "refund"] as const).map(option =>
                    option === "credit" && !chain.canCreditOrder ? null : (
                      <label key={option} className="flex min-h-9 items-center gap-2 rounded-lg border border-input px-3 has-[:checked]:bg-slate-50 has-[:disabled]:text-slate-500">
                        <input type="radio" name="payment-decision" className="size-4" value={option}
                          checked={decision === option} disabled={option !== "refund" && !!blockedReason}
                          onChange={() => setDecision(option)} />
                        {t(`settings.marketFinance.topupRecovery.${option}`)}
                      </label>
                    ))}
                </fieldset>
                {blockedReason && <Alert status="warning">{t(blockedReason, { count: chain.confirmations, minimum: chain.minimum ?? "—" })}</Alert>}
                {returning ? <>
                  <Alert status="warning">{t("settings.marketFinance.topupRecovery.refundNote")}</Alert>
                  <OwnerField label={t("settings.marketFinance.topupRecovery.refundReference")} required maxLength={128}
                    value={reference} onChange={event => setReference(event.target.value)} inputClassName="h-9 font-mono"
                    invalid={!!reference && !canConfirm} help={t("settings.marketFinance.topupRecovery.refundHelp")} />
                </> : <div className="grid gap-1 rounded-lg border border-slate-300 bg-slate-50 p-3">
                  <span className="font-medium tabular-nums">{t("walletPolicy.ownerCreditSplit", { credit: formatMinorUsd(chain.creditMinor), fee: formatMinorUsd(chain.feeMinor) })}</span>
                  {decision === "credit_received" && <p className="text-xs text-slate-600">{t("settings.marketFinance.topupRecovery.correctionNote")}</p>}
                </div>}
              </>}
              {credit && busy && !creditPreview ? <p role="status" className="text-slate-500">{t("settings.marketFinance.topupRecovery.checking")}</p> : null}
              <div aria-live="polite" className="grid gap-2">
                {creditPreview?.kind === "manual" && action === "credit" ? <Alert status={creditPreview.credited ? "warning" : "success"}>
                  <div className="grid gap-1">
                    <span>{t("settings.marketFinance.topupRecovery.creditPreview", {
                      status: creditPreview.gatewayStatus,
                      source: creditPreview.paidSource ?? "—",
                      amount: formatMinorUsd(creditPreview.amountMinor),
                      token: paymentTokenLabel(creditPreview.tokenId).label,
                    })}</span>
                    <span>{t("walletPolicy.ownerCreditSplit", { credit: formatMinorUsd(creditPreview.creditMinor), fee: formatMinorUsd(creditPreview.feeMinor) })}</span>
                  </div>
                </Alert> : null}
                {reversePreview && previewCurrent && action === "reverse" ? <Alert status={reversePreview.shortfallMinor > 0 ? "warning" : "success"}>
                  <div className="grid gap-1">
                    <span>{t("settings.marketFinance.topupRecovery.reversePreview", {
                      amount: formatMinorUsd(reversePreview.amountMinor),
                      fromWallet: formatMinorUsd(reversePreview.fromWalletMinor),
                      shortfall: formatMinorUsd(reversePreview.shortfallMinor),
                    })}</span>
                    <span>{t("walletPolicy.ownerReverseSplit", { principal: formatMinorUsd(reversePreview.principalMinor), fee: formatMinorUsd(reversePreview.feeMinor) })}</span>
                    <span className="text-xs">{t("settings.marketFinance.owner.previewNote")}</span>
                  </div>
                </Alert> : null}
                {hasPreview && !previewCurrent ? <p className="text-xs text-amber-800">{t("settings.marketFinance.owner.previewStale")}</p> : null}
                {error ? <Alert status="danger" className="[overflow-wrap:anywhere]"><MoneyError>{error}</MoneyError></Alert> : null}
              </div>
            </Modal.Body>
            <Modal.Footer>
              <Button className="h-11" type="button" variant="outline" isDisabled={busy} onPress={onClose}>{t("common.cancel")}</Button>
              {allowCancel && error && !hasPreview && topup?.status !== "review_required" && <Button className="h-11" type="button" variant="outline" isDisabled={busy} onPress={() => void cancelUnpaid()}>
                {t("settings.marketFinance.topupRecovery.cancelGateway")}
              </Button>}
              {!credit || needsHash || !hasPreview ? <Button className="h-11" type="submit" variant="outline" isDisabled={busy || !inputsValid}>
                {busy ? <Loader2 className="size-4 animate-spin" aria-hidden="true" /> : null}
                {t("settings.marketFinance.owner.preview")}
              </Button> : null}
              <Button className="h-11" type="button" variant="primary" isDisabled={busy || !inputsValid || !previewCurrent || !canConfirm} onPress={() => void run(false)}>
                {t(chain ? `settings.marketFinance.topupRecovery.${decision}` : credit ? "settings.marketFinance.topupRecovery.creditConfirm" : "settings.marketFinance.owner.confirm")}
              </Button>
            </Modal.Footer>
          </form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
