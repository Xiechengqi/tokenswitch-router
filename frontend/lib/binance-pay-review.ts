import type { BinanceCredit, BinanceResolution } from "./binance-pay-api";
import type { MessageKey, MessageValues } from "./i18n";
import type { BinanceBuyerPayment, MarketWalletTopup } from "./market-wallet-api";
import { formatMinorUsd } from "./market-wallet-money";

type Translate = (key: MessageKey, values?: MessageValues) => string;

// The server previews the exact same frozen terms it checks on confirmation.
export function binanceDecision(credit: BinanceCredit) {
  const blocked = credit.action === "blocked";
  const action: BinanceResolution = blocked ? "refund" : credit.action;
  const reason: MessageKey | null = blocked ? `binancePay.owner.blocked.${credit.reason}` : null;
  return { action, reason };
}

export function validRefundReference(value: string) {
  return /^[A-Za-z0-9-]{1,64}$/.test(value);
}

export function binanceReviewReason(reason: string | null): MessageKey {
  switch (reason) {
    case "binance_currency_mismatch":
    case "binance_amount_mismatch":
    case "binance_outside_window":
    case "binance_order_type":
      return `binancePay.reason.${reason}`;
    case "binance_payer_conflict": return "binancePay.cashier.payer";
    case "binance_duplicate_payment": return "binancePay.cashier.duplicate";
    default: return "binancePay.cashier.review";
  }
}

export function binancePaymentText(payment: BinanceBuyerPayment, t: Translate) {
  const received = payment.received ?? "";
  if (payment.state === "refunded") {
    return t("binancePay.cashier.refunded", { received, reference: payment.refundReference ?? "" });
  }
  if (payment.state === "credited_received") {
    return t("binancePay.cashier.corrected", {
      received, credit: formatMinorUsd(payment.creditMinor!), fee: formatMinorUsd(payment.feeMinor!),
    });
  }
  if (payment.state === "matched") return t("binancePay.cashier.received", { received });
  if (payment.reason === "binance_duplicate_payment") return t("binancePay.cashier.duplicateBody");
  return received ? t("binancePay.cashier.received", { received }) : t("binancePay.cashier.possible");
}

export function binanceStatus(order: Pick<MarketWalletTopup, "status" | "correctsOrderId" | "correctionOrderId" | "binancePayments">): MessageKey | null {
  if (order.correctsOrderId) return "walletPage.correction";
  if (order.status === "credited") {
    if (order.binancePayments?.some(p => p.state === "review")) return "binancePay.cashier.duplicate";
    // The extra payment is on the correction. This order was credited normally.
    return order.binancePayments?.some(p => p.state === "refunded") ? "walletPage.extraRefunded" : null;
  }
  if (order.correctionOrderId) return "walletPage.corrected";
  if (order.binancePayments?.some(p => p.state === "refunded")) return "walletPage.refunded";
  const review = order.binancePayments?.find(p => p.state === "review");
  return review ? binanceReviewReason(review.reason) : null;
}
