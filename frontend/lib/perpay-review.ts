import type { MessageKey, MessageValues } from "./i18n";
import type { MarketWalletTopup } from "./market-wallet-api";
import { formatCnyFen, formatMinorUsd } from "./market-wallet-money";
import type { PerpayComparison } from "./perpay-api";

export type PerpayChoice = "credit_received" | "credit" | "refund";

export function perpayChoice({ receivedBlock, orderBlock }: Pick<PerpayComparison, "receivedBlock" | "orderBlock">) {
  // Credit is capped at the order amount, so an order that can be credited as it stands needs no correction order.
  const decision: PerpayChoice = !orderBlock ? "credit" : !receivedBlock ? "credit_received" : "refund";
  const reason: MessageKey | null = receivedBlock ? `perpay.owner.block.${receivedBlock}` : null;
  return { decision, reason };
}

type BuyerOrder = Pick<MarketWalletTopup, "perpay" | "status" | "refundReference" | "correctionOrderId" |
  "correctsOrderId" | "creditAmountMinor" | "platformFeeMinor">;

export function perpayStatus(order: BuyerOrder, t: (key: MessageKey, values?: MessageValues) => string) {
  const payment = order.perpay;
  if (!payment) return null;
  if (order.refundReference) return t("perpay.returned", { reference: order.refundReference });
  if (order.correctionOrderId) return t("walletPage.corrected");
  if (payment.review || order.status === "review_required") {
    return t("perpay.reviewDue", { amount: formatCnyFen(payment.cnyAmountFen) });
  }
  if (order.status === "credited") return t("perpay.credited", {
    credit: formatMinorUsd(order.creditAmountMinor), fee: formatMinorUsd(order.platformFeeMinor),
  });
  if (order.status === "cancelled" || order.status === "expired") return t("perpay.closed");
  return null;
}
