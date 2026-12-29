import type { OrderDetail, VoucherDisputeDetail } from "@/lib/market-vouchers";
import { voucherDecisionWait, type VoucherText } from "@/lib/voucher-text";

type Detail = Pick<OrderDetail, "role" | "dispute" | "state" | "restricted" | "reopenedAs">;

export function canAppeal(order: Detail) {
  const d = order.dispute;
  return order.role === "buyer" && order.restricted && d?.decision?.action === "falsePayment" && !d.appeal && !d.review;
}

// Only the server decides which party still has time to reply.
export function decisionWait(d: Detail["dispute"], t: VoucherText) {
  const seller = d?.sellerDueAt && voucherDecisionWait("seller", d.sellerDueAt, t);
  const buyer = d?.buyerDueAt && voucherDecisionWait("buyer", d.buyerDueAt, t);
  return { seller, buyer, text: [seller, buyer].filter(Boolean).join(t(" ", "")) };
}

export function VoucherDispute({ order, t }: { order: Detail; t: VoucherText }) {
  const d = order.dispute;
  if (!d) return null;
  const { decision, question, appeal, review } = d;
  const roles = { buyer: t("Buyer", "买家"), seller: t("Seller", "卖家"), system: t("System", "系统") };
  const result = decision?.action === "delivered" ? t("Vouchers awarded to the buyer", "裁决：卡密交给买家")
    : decision?.action === "lateClosed" ? t("Late payment review closed", "迟到付款核对已结束")
    : decision?.action === "falsePayment" ? t("False payment confirmed. Vouchers returned to the seller", "裁决：虚假付款，卡密归还卖家")
    : t("Vouchers returned to the seller", "裁决：卡密归还卖家");
  const stamp = (at: string) => (
    <time className="text-xs font-normal tabular-nums text-slate-600" dateTime={at}>{new Date(at).toLocaleString()}</time>
  );
  const entry = (label: string, item: VoucherDisputeDetail["buyer"], reason = false) => (
    <div className="grid min-w-0 gap-0.5">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <strong className="font-semibold text-slate-900">{label}</strong>
        {item && stamp(item.at)}
      </div>
      {item
        ? <p className="min-w-0 whitespace-pre-wrap wrap-anywhere">{reason && t("Reason: ", "理由：")}{item.note}</p>
        : <p className="text-slate-600">{t("No reply yet", "还没有回应")}</p>}
    </div>
  );
  return (
    <section className="grid min-w-0 grid-cols-1 gap-3 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm leading-5 text-slate-700 wrap-anywhere">
      {decision ? (
        <div className="grid min-w-0 gap-1">
          {entry(result, decision, true)}
          {order.role === "buyer" && order.state === "returned" && (
            <p>{t("The platform did not handle the payment. If you paid, use your transaction record to ask the seller for a refund.",
              "平台没有经手这笔钱，如果确实付过款，请拿流水联系卖家退款。")}</p>
          )}
        </div>
      ) : order.state === "delivered" || order.reopenedAs ? (
        <strong>{t("The seller confirmed payment and delivered the vouchers.", "卖家已确认收款并交卡。")}</strong>
      ) : null}
      {review && entry(review.action === "upheld" ? t("Decision upheld. Purchases remain restricted", "维持原判，购买限制仍有效")
        : t("Purchase restriction cleared for this order", "本单购买限制已解除"), review, true)}
      {appeal && entry(review ? t("Buyer appeal", "买家申诉") : t("Buyer appeal awaiting review", "买家申诉，待复核"), appeal)}
      {decision?.action === "falsePayment" && (
        <p>{t("An appeal can only lift the purchase restriction. Vouchers and money stay unchanged.",
          "申诉只能解除购买限制。卡密和款项不变。")}</p>
      )}
      <div className="flex flex-wrap items-baseline gap-x-2 font-medium text-slate-900">
        <span>{d.kind === "late" ? t("Late payment reported", "报告迟到付款") : t("Dispute opened", "发起争议")} · {roles[d.openedBy]}</span>
        {stamp(d.openedAt)}
      </div>
      {question && entry(question.action === "askedBuyer" ? t("Handler’s question for the buyer", "处理人问买家")
        : question.action === "askedSeller" ? t("Handler’s question for the seller", "处理人问卖家")
        : t("Handler’s question for both parties", "处理人问双方"), question)}
      <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
        {entry(roles.buyer, d.buyer)}
        {entry(roles.seller, d.seller)}
      </div>
    </section>
  );
}
