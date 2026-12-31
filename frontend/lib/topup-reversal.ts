import type { MessageKey, MessageValues } from "./i18n";
import type { MarketFinanceTopup, MarketWalletTopup } from "./market-wallet-api";
import { formatMinorUsd } from "./market-wallet-money";

type Translate = (key: MessageKey, values?: MessageValues) => string;
type CreditedOrder = Pick<MarketWalletTopup, "amountMinor" | "creditAmountMinor" | "platformFeeMinor">;
type Credit = Pick<MarketWalletTopup, "amountMinor" | "creditAmountMinor" | "reversedMinor" | "reversedCreditMinor">;
type OwnerOrder = Pick<MarketFinanceTopup, "status" | "amountMinor" | "reversedMinor" | "refundRecorded" | "gatewayKind">;

export function fullyReversed(order: Pick<Credit, "amountMinor" | "reversedMinor">) {
  return (order.reversedMinor ?? 0) >= order.amountMinor;
}

export function topupCreditedText(order: CreditedOrder, t: Translate) {
  const credit = formatMinorUsd(order.creditAmountMinor ?? order.amountMinor);
  return order.platformFeeMinor > 0
    ? t("marketWallet.chainCredited", { credit, fee: formatMinorUsd(order.platformFeeMinor) })
    : t("binancePay.cashier.creditedBody", { credit });
}

export function topupReversalText(order: Credit, t: Translate) {
  if (!order.reversedMinor || order.reversedCreditMinor == null) return null;
  const debit = formatMinorUsd(order.reversedCreditMinor);
  return fullyReversed(order)
    ? t("marketWallet.reversed", { debit })
    : t("marketWallet.partiallyReversed", { credit: formatMinorUsd(order.creditAmountMinor), debit });
}

export function reversalForm(order: OwnerOrder, checked = false) {
  const remaining = Math.max(0, order.amountMinor - (order.reversedMinor ?? 0));
  return {
    remaining,
    canReverse: order.status === "credited" && order.gatewayKind !== "perpay" && remaining > 0,
    confirmed: !!order.refundRecorded || checked,
  };
}
