import type { MessageKey, MessageValues } from "./i18n";
import { paymentChainName, paymentTokenLabel } from "./market-payment-tokens";
import type { ChainDecision, ChainPaymentPreview, MarketWalletTopup } from "./market-wallet-api";
import { formatMinorUsd } from "./market-wallet-money";

type Translate = (key: MessageKey, values?: MessageValues) => string;

export function chainDecision({ blocked, canCreditOrder }: Pick<ChainPaymentPreview, "blocked" | "canCreditOrder">) {
  const decision: ChainDecision = blocked ? "refund" : canCreditOrder ? "credit" : "credit_received";
  const reason: MessageKey | null = blocked ? `settings.marketFinance.topupRecovery.blockedCredit.${blocked}` : null;
  return { decision, reason };
}

export function validChainRefundReference(value: string) {
  return /^[A-Za-z0-9_-]{1,128}$/.test(value);
}

export function chainComparison(payment: ChainPaymentPreview, t: Translate) {
  const amount = (value: string | null, tokenId: string | null) =>
    value ? [value, tokenId && (paymentTokenLabel(tokenId).symbol || tokenId)].filter(Boolean).join(" ") : "—";
  return t("settings.marketFinance.topupRecovery.compare", {
    due: amount(payment.payableAmount, payment.payableTokenId),
    received: amount(payment.settledAmount, payment.tokenId),
    network: payment.chain ? paymentChainName(payment.chain) : "—",
  });
}

type BuyerReview = Pick<MarketWalletTopup, "reviewReason" | "reviewPayable" | "amountMinor" | "confirmations" | "minimumConfirmations" | "refundReference">;

export function chainReviewText(order: BuyerReview, t: Translate) {
  if (order.refundReference) return t("marketWallet.chainReturned", { reference: order.refundReference });
  switch (order.reviewReason) {
    case "paid_amount_short": return t("marketWallet.chainShort", { due: order.reviewPayable ?? formatMinorUsd(order.amountMinor) });
    case "paid_method_not_allowed": return t("marketWallet.chainMethod");
    case "paid_amount_missing": return t("marketWallet.chainAmountMissing");
    case "paid_confirmations_low":
      return order.minimumConfirmations && order.confirmations != null
        ? t("marketWallet.chainWaiting", { count: order.confirmations, minimum: order.minimumConfirmations })
        : t("marketWallet.chainConfirming");
    case "terminal_payment_marker": return t("marketWallet.chainTerminal");
    default: return null;
  }
}
