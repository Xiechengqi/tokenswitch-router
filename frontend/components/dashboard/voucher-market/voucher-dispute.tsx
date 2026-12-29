import type { OrderDetail, VoucherDisputeDetail } from "@/lib/market-vouchers";
import { voucherDecisionWait, type VoucherText } from "@/lib/voucher-text";
import { Button } from "@heroui/react";
import { actionButton, field } from "./voucher-controls";

type Detail = Pick<OrderDetail, "role" | "dispute" | "state" | "lateState" | "restricted" | "reopenedAs">;

export function canAppeal(order: Detail) {
  const d = order.dispute;
  return order.role === "buyer" && order.restricted && !!d && !d.appeal && !d.review &&
    ((order.state === "returned" && d.decision?.action === "falsePayment") ||
      (order.state === "delivered" && d.decision?.action === "reversalConfirmed"));
}

export function canReportReversal(order: Pick<OrderDetail, "role" | "state" | "reversalDeadline">, now: number) {
  return order.role === "seller" && order.state === "delivered" &&
    !!order.reversalDeadline && now < Date.parse(order.reversalDeadline);
}

type Draft = { note: string; setNote: (note: string) => void };

export function OrderNote({ note, setNote, label, placeholder }: Draft & { label: string; placeholder?: string }) {
  return (
    <label className="grid min-w-0 gap-1.5 text-sm font-medium text-slate-700">
      {label}
      <textarea maxLength={800} placeholder={placeholder} rows={3} className={`${field} py-2 font-normal`}
        value={note} onChange={(e) => setNote(e.target.value)} />
    </label>
  );
}

export function ReversalReport({ note, setNote, busy, submit, t }: Draft & {
  busy: boolean; submit: () => void; t: VoucherText;
}) {
  return (
    <details className="min-w-0 rounded-lg border border-slate-300 px-3 text-sm">
      <summary className="h-9 cursor-pointer rounded font-medium leading-9 text-slate-700 focus-visible:outline-offset-[-2px]">
        {t("Was the payment reversed?", "付款被撤回了？")}
      </summary>
      <div className="grid min-w-0 grid-cols-1 gap-2 pb-3">
        <OrderNote label={t("Explain what happened", "撤回说明")} note={note} setNote={setNote} />
        <Button size="sm" variant="primary" className={`${actionButton} max-w-full justify-self-start whitespace-normal`}
          isDisabled={busy || !note.trim()} onPress={submit}>
          {t("Submit for review", "提交给处理人")}
        </Button>
        <p className="text-xs leading-5 text-amber-800">
          {t("The vouchers were delivered. The balance can’t be recovered. If confirmed, the buyer can no longer buy vouchers.",
            "卡密已交付，余额追不回来。确认后，这个买家不能再买卡密。")}
        </p>
      </div>
    </details>
  );
}

export function ReversalActions({ role, ready, waitId, settle, resolve, t }: {
  role: Detail["role"]; ready: boolean; waitId?: string;
  settle: () => void; resolve: (decision: "reversalConfirmed" | "reversalDismissed") => void; t: VoucherText;
}) {
  const button = `${actionButton} max-w-full whitespace-normal`;
  if (role === "buyer") return null;
  if (role === "seller") return (
    <Button size="sm" variant="primary" className={button} isDisabled={!ready} onPress={settle}>
      {t("Payment received, close case", "款已补回，结案")}
    </Button>
  );
  return (
    <>
      <Button size="sm" variant="outline" className={button} isDisabled={!ready || !!waitId}
        aria-describedby={waitId} onPress={() => resolve("reversalConfirmed")}>
        {t("Confirm reversal and block purchases", "确认撤回，停止购买")}
      </Button>
      <Button size="sm" variant="outline" className={button} isDisabled={!ready} onPress={() => resolve("reversalDismissed")}>
        {t("Dismiss and close case", "不认可，结案")}
      </Button>
    </>
  );
}

export function BuyerRecord({ record, t }: { record: NonNullable<OrderDetail["buyerRecord"]>; t: VoucherText }) {
  const { ageDays, bought, openReversals } = record;
  return (
    <div className="grid min-w-0 gap-1 text-sm tabular-nums text-slate-700">
      <p>{t(`Buyer joined ${ageDays} ${ageDays === 1 ? "day" : "days"} ago. Purchases in the last 90 days: ${bought}.`,
        `买家注册 ${ageDays} 天，近 90 天成交 ${bought} 笔。`)}</p>
      {openReversals > 0 && <p className="text-amber-800">{t(
        `${openReversals} payment ${openReversals === 1 ? "reversal" : "reversals"} under review.`,
        `有 ${openReversals} 笔付款撤回正在核对。`)}</p>}
    </div>
  );
}

// Only the server decides which party still has time to reply.
export function decisionWait(d: Detail["dispute"], t: VoucherText) {
  const seller = d?.sellerDueAt && voucherDecisionWait("seller", d.sellerDueAt, t);
  const buyer = d?.buyerDueAt && voucherDecisionWait("buyer", d.buyerDueAt, t, d.kind === "reversed");
  return { seller, buyer, text: [seller, buyer].filter(Boolean).join(t(" ", "")) };
}

/** What this party should do now, if the handler still waits for them. */
export function replyPrompt(order: Detail, t: VoucherText) {
  const { role, dispute: d } = order;
  const reversal = d?.kind === "reversed" && !d.decision;
  if (!d || role === "handler" || (!reversal && order.state !== "disputed" && order.lateState !== "open")) return "";
  const mine = d[role], due = role === "buyer" ? d.buyerDueAt : d.sellerDueAt, q = d.question;
  const asked = !!q && q.action !== (role === "buyer" ? "askedSeller" : "askedBuyer") && (!mine || mine.at < q.at);
  const reversed = reversal && role === "buyer";
  if (!asked && !due && !reversed) return "";
  const time = due && new Date(due).toLocaleString();
  return [
    reversed && t("The seller says this payment was reversed. If it wasn’t, give the payment time and transaction ID. If it was, pay the seller again.",
      "卖家说这笔付款被撤回了。没有撤回，请写明付款时间和流水号。确实撤回了，请补付给卖家。"),
    asked ? t("The handler is waiting for your answer. Reply below.", "处理人在等你回答，请在下方回复。")
      : reversed ? ""
      : role === "buyer" ? t("Add the payment time and transaction ID below.", "请在下方写付款时间和流水号。")
      : t("Check your account. Deliver if the money arrived. Otherwise, say so below.", "请查收款账户。收到就交卡，没收到就在下方写明。"),
    time && t(`After ${time}, the handler can decide without your reply.`, `${time} 后处理人可以直接裁决。`),
  ].filter(Boolean).join(t(" ", ""));
}

export function VoucherDispute({ order, t }: { order: Detail; t: VoucherText }) {
  const d = order.dispute;
  if (!d) return null;
  const { decision, question, appeal, review } = d;
  const prompt = replyPrompt(order, t);
  const confirmed = !decision && d.kind !== "reversed" && (order.state === "delivered" || !!order.reopenedAs);
  const roles = { buyer: t("Buyer", "买家"), seller: t("Seller", "卖家"), system: t("System", "系统") };
  const result = decision?.action === "delivered" ? t("Vouchers awarded to the buyer", "裁决：卡密交给买家")
    : decision?.action === "reversalSettled" ? t("Seller received the replacement payment. Case closed", "款已补回，卖家已结案")
    : decision?.action === "reversalDismissed" ? t("Payment reversal dismissed. Case closed", "未认定付款撤回，已结案")
    : decision?.action === "reversalConfirmed" ? t("Payment reversal confirmed", "已确认付款撤回")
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
      {item ? item.note &&
        <p className="min-w-0 whitespace-pre-wrap wrap-anywhere">{reason && t("Reason: ", "理由：")}{item.note}</p>
        : <p className="text-slate-600">{decision || confirmed ? t("No reply", "没有回应") : t("No reply yet", "还没有回应")}</p>}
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
      ) : confirmed ? (
        <strong>{t("The seller confirmed payment and delivered the vouchers.", "卖家已确认收款并交卡。")}</strong>
      ) : null}
      {review && entry(review.action === "upheld" ? t("Decision upheld. Purchases remain restricted", "维持原判，购买限制仍有效")
        : t("Purchase restriction cleared for this order", "本单购买限制已解除"), review, true)}
      {appeal && entry(review ? t("Buyer appeal", "买家申诉") : t("Buyer appeal awaiting review", "买家申诉，待复核"), appeal)}
      {decision?.action === "reversalConfirmed" && order.restricted && !review && (
        <p className="text-amber-800">{t("The buyer can no longer buy vouchers.", "买家不能再买卡密。")}</p>
      )}
      {(decision?.action === "falsePayment" || decision?.action === "reversalConfirmed") && (
        <p>{t("An appeal can only lift the purchase restriction. Vouchers and money stay unchanged.",
          "申诉只能解除购买限制。卡密和款项不变。")}</p>
      )}
      <div className="flex flex-wrap items-baseline gap-x-2 font-medium text-slate-900">
        <span>{d.kind === "reversed" ? t("Payment reversal reported", "报告付款撤回")
          : d.kind === "late" ? t("Late payment reported", "报告迟到付款") : t("Dispute opened", "发起争议")} · {roles[d.openedBy]}</span>
        {stamp(d.openedAt)}
      </div>
      {question && entry(question.action === "askedBuyer" ? t("Handler’s question for the buyer", "处理人问买家")
        : question.action === "askedSeller" ? t("Handler’s question for the seller", "处理人问卖家")
        : t("Handler’s question for both parties", "处理人问双方"), question)}
      <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
        {entry(roles.buyer, d.buyer)}
        {(d.seller || !confirmed) && entry(roles.seller, d.seller)}
      </div>
      {prompt && <p className="font-medium tabular-nums text-amber-800">{prompt}</p>}
    </section>
  );
}
