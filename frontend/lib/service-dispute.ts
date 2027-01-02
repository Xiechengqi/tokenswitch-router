import { FinancialConfirmCancelled } from "./financial-confirm";
import type { MessageKey, MessageValues } from "./i18n";
import type { AdminServiceDispute, DisputeDecision, DisputeSide, MarketServiceDispute } from "./market-wallet-api";
import { formatWalletUnits, parseNonNegativeUsdMinor } from "./market-wallet-money";

export const disputeReasons = ["service_unavailable", "billing_incorrect", "service_quality"] as const;
const reasons = [...disputeReasons, "seller_reclaim", "seller_reclaim_contested"] as const;

export function validDisputeNote(value: string) {
  const length = Array.from(value.trim()).length;
  return length >= 5 && length <= 1000;
}

export function canWriteDisputeNote(item: MarketServiceDispute, side: DisputeSide) {
  return item.status === "open" && item.reasonCode !== "seller_reclaim"
    && !(side === "buyer" ? item.buyerNote : item.sellerNote);
}

export function refundMinor(decision: DisputeDecision, amount: string, available: string) {
  if (decision === "no_refund") return 0;
  const minor = parseNonNegativeUsdMinor(amount);
  return minor && BigInt(minor) * 86_400n <= BigInt(available) ? minor : null;
}

export type DisputeDecisionDraft = {
  selected: AdminServiceDispute;
  decision?: DisputeDecision;
  amount: string;
  note: string;
  confirmed: boolean;
};

export function failedDisputeDecision(draft: DisputeDecisionDraft, cause: unknown, refreshed?: AdminServiceDispute[]) {
  // Only a successful refresh can tell us the dispute has left the queue.
  const selected = refreshed ? refreshed.find(item => item.id === draft.selected.id) : draft.selected;
  return {
    draft: selected ? { ...draft, selected } : null,
    error: cause instanceof FinancialConfirmCancelled ? undefined : cause,
  };
}

export function disputeText(item: MarketServiceDispute, locale: string, t: (key: MessageKey, values?: MessageValues) => string) {
  const reason = reasons.find(code => code === item.reasonCode);
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium" });
  const empty = t("marketWallet.disputes.empty");
  return {
    name: item.serviceName || t("marketWallet.disputes.service"),
    reason: reason ? t(`marketWallet.disputeReason.${reason}`) : t("marketWallet.disputeReason.other"),
    dates: [
      t("marketWallet.disputes.opened", { date: date.format(new Date(item.createdAt)) }),
      item.resolvedAt && t("marketWallet.disputes.resolved", { date: date.format(new Date(item.resolvedAt)) }),
    ].filter(Boolean).join(" · "),
    reclaimNote: item.reclaim?.violation && item.reclaim.sellerNote
      ? t("marketWallet.disputes.reclaimNote", { note: item.reclaim.sellerNote }) : null,
    buyer: item.buyerNote || empty,
    seller: item.sellerNote || (canWriteDisputeNote(item, "seller") ? t("marketWallet.disputes.waiting") : empty),
    result: item.status === "open" ? null : BigInt(item.refundedUnits) > 0n
      ? t("marketWallet.disputes.refunded", { amount: formatWalletUnits(item.refundedUnits, "$", locale) })
      : t("marketWallet.disputes.noRefund"),
  };
}
