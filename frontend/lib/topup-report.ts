import { isBinancePayTopup } from "./binance-pay-api";
import type { MarketWalletTopup } from "./market-wallet-api";

type Order = Pick<MarketWalletTopup, "status" | "perpay" | "paymentTokenId" | "refundReference" |
  "correctsOrderId" | "correctionOrderId" | "canReportPayment" | "paymentReport">;

/** A hosted order with a result stays in the wallet just like a direct order. */
export function topupResult(order: Order) {
  return !isBinancePayTopup(order) && (!!order.perpay?.review || !!order.refundReference ||
    !!order.correctionOrderId || ["review_required", "expired", "cancelled", "credited"].includes(order.status));
}

export function reportState(order: Order) {
  if (!topupResult(order) || order.status === "credited" || order.correctsOrderId ||
    order.correctionOrderId || order.refundReference) return null;
  if (!order.paymentReport) return order.canReportPayment ? "new" : null;
  const result = order.paymentReport.result;
  return !result ? "pending" : result === "not_found" ? "not_found" : null;
}

export function validPaymentReference(reference: string, alipay: boolean) {
  return (alipay ? /^[0-9]{16,64}$/ : /^[A-Za-z0-9]{16,128}$/).test(reference);
}
