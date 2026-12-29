import type { MessageKey, MessageValues } from "./i18n";
import type { MarketFinanceTopup, MarketWalletTopup } from "./market-wallet-api";
import { formatMinorUsd } from "./market-wallet-money";

type Credit = Pick<MarketWalletTopup, "amountMinor" | "creditAmountMinor" | "reversedMinor" | "reversedCreditMinor">;
type OwnerOrder = Pick<MarketFinanceTopup, "status" | "amountMinor" | "reversedMinor" | "refundRecorded" | "gatewayKind">;

export function fullyReversed(order: Pick<Credit, "amountMinor" | "reversedMinor">) {
  return (order.reversedMinor ?? 0) >= order.amountMinor;
}

export function topupReversalText(order: Credit, t: (key: MessageKey, values?: MessageValues) => string) {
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
