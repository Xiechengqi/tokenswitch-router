// Voucher wording that the shared money errors need. They load on every page
// with a wallet, so this must not import the voucher market itself.

export type VoucherText = (en: string, zh: string) => string;

export function voucherDecisionWait(role: "buyer" | "seller", dueAt: string, t: VoucherText, reversal = false) {
  const time = new Date(dueAt).toLocaleString();
  if (reversal) return t(`The buyer hasn't replied. You can confirm the reversal after ${time}.`,
    `买家还没回应，${time} 后才能确认撤回。`);
  return role === "seller"
    ? t(`The seller hasn't replied. You can award the vouchers to the buyer after ${time}.`, `卖家还没回应，${time} 后才能判给买家。`)
    : t(`The buyer hasn't replied. You can return the vouchers or confirm false payment after ${time}.`, `买家还没回应，${time} 后才能归还卖家或判定虚假付款。`);
}

const currencySymbol: Record<string, string> = { USD: "$", CNY: "¥" };
/** `$1,234.50` / `¥7.20`; an unknown currency keeps its code (`EUR 3.00`). */
export function money(minor: number | bigint, currency = "USD") {
  if (typeof minor === "number" && !Number.isSafeInteger(minor)) return "—";
  const cents = BigInt(minor);
  if (cents < 0n) return "—";
  const amount = `${(cents / 100n).toLocaleString("en-US")}.${(cents % 100n).toString().padStart(2, "0")}`;
  const symbol = currencySymbol[currency];
  return symbol ? symbol + amount : `${currency} ${amount}`;
}
/** The amount to type into a payment app: `1234.50`, no symbol or separators. */
export function plainAmount(minor: number) {
  return money(minor).slice(1).replaceAll(",", "");
}
/** A face value: whole dollars without cents (`$10`). */
export function faceLabel(minor: number) {
  return minor % 100 === 0
    ? `$${(minor / 100).toLocaleString("en-US")}`
    : money(minor);
}

export function voucherReopenReason(reason: unknown, t: VoucherText) {
  switch (reason) {
    case "cancelled": return t("Cancelled orders need a payment review.", "订单已取消，需要核对付款。");
    case "tooLate": return t("More than 24 hours have passed since the deadline.", "已超过付款截止时间 24 小时。");
    case "falsePayment": return t("A false payment restriction is still active.", "虚假付款限制尚未解除。");
    case "openRecovery": return t("Another restored order is still open.", "另有一笔恢复的订单还没结束。");
    case "noResolver": return t("No independent handler is available.", "暂时没有独立处理人。");
    case "stock": return t("The seller has too few matching vouchers in one listing.", "卖家同一挂售的卡密不足。");
    case "financeHold": return t("The platform is checking its records, so this order can’t be restored yet.", "平台正在核对账目，暂时不能恢复这笔订单。");
    case "paused": return t("Wallet transfers are paused.", "钱包转账已暂停。");
    case "sellerOutflow": return t("The seller's transfer limit would be exceeded.", "卖家转出额度不足。");
    case "buyerIncoming": return t("The buyer's receiving limit would be exceeded.", "买家转入额度不足。");
    default: return t("Automatic recovery is unavailable.", "暂时无法自动恢复。");
  }
}
