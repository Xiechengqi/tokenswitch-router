import { ApiError } from "@/lib/api";
import { messages, type MessageKey, type MessageValues } from "@/lib/i18n";
import { formatMinorUsd, topupBounds } from "@/lib/market-wallet-money";
import { passwordLimitText, retrySeconds } from "@/lib/password-limit";
import { faceLabel, money, voucherDecisionWait, voucherReopenReason } from "@/lib/voucher-text";

type Translate = (key: MessageKey, values?: MessageValues) => string;

export function walletErrorCode(cause: unknown): string | undefined {
  if (cause && typeof cause === "object" && "code" in cause && typeof cause.code === "string") return cause.code;
  return undefined;
}

// Both legacy messages and stable codes point to the same bilingual catalogs.
const known: Record<string, MessageKey> = {
  "Login required": "moneyError.login",
  "login required": "moneyError.login",
  "login session is no longer valid": "moneyError.login",
  "Too many password attempts.": "moneyError.passwordLater",
  "Too many password attempts. Try again later or use an email code.": "moneyError.passwordLater",
  "too many confirmation requests; retry in a minute": "moneyError.confirmLater",
  "Wallet account changed; reload before continuing": "moneyError.accountChanged",
  "An active verified wallet account is required": "moneyError.verified",
  "This listing is temporarily unavailable": "walletVoucher.error.unavailable",
  "Too many unfinished purchases": "walletVoucher.error.unfinished",
  "This action is unavailable for the current order": "walletVoucher.error.orderMoved",
  "Resolve the overdue payment before accepting new orders": "walletVoucher.error.overdue",
  "Order inventory needs reconciliation": "walletVoucher.error.reviewOrder",
  "Card funding or custody needs reconciliation": "walletVoucher.error.reviewCard",
  "Voucher funding needs reconciliation": "walletVoucher.error.reviewCard",
  "Voucher redemption evidence mismatch": "walletVoucher.error.reviewCard",
  "Choose another seller's listing": "walletVoucher.error.self",
  "Use a PNG or JPEG payment QR image up to 64 KiB": "walletVoucher.error.qrSize",
  "Invalid payment QR image": "walletVoucher.error.qrInvalid",
  "Too many order notes in one hour": "walletVoucher.error.notes",
  "Too many purchase attempts": "walletVoucher.error.attempts",
  "Voucher record unavailable": "walletVoucher.error.record",
  "Wallet transfers are paused": "walletVoucher.error.paused",
  "Outstanding voucher inventory limit exceeded": "walletVoucher.error.inventory",
  "Insufficient available funds after service commitments": "walletVoucher.error.funds",
  "Shared wallet outflow limit exceeded": "walletVoucher.error.outflow",
  "Inventory or terms changed; refresh and review": "walletVoucher.error.terms",
  "Listing terms changed": "walletVoucher.error.listing",
  "Order changed; review the current state": "walletVoucher.error.order",
  "Order changed; review the evidence": "walletVoucher.error.evidence",
  "Set up how buyers pay you before listing": "walletVoucher.error.payment",
  "Choose USD or CNY": "walletVoucher.error.currency",
  "The exchange rate is unavailable; try again later": "walletVoucher.error.rate",
  "The price moved with the exchange rate; review the new price": "walletVoucher.error.price",
  "Select between 1 and 100 distinct cards": "walletVoucher.error.distinct",
  "Only unused cards show their code": "walletVoucher.error.unused",
  VOUCHER_CODE_UNAVAILABLE: "walletVoucher.error.unused",
  "Viewing these codes would exceed today's wallet outflow limit": "walletVoucher.error.reveal",
  VOUCHER_REVEAL_LIMIT: "walletVoucher.error.reveal",
  "This voucher was already redeemed": "walletVoucher.error.redeemed",
  VOUCHER_ALREADY_REDEEMED: "walletVoucher.error.redeemed",
  "This voucher is frozen for review": "walletVoucher.error.frozen",
  VOUCHER_FROZEN: "walletVoucher.error.frozen",
  "Too many incorrect voucher codes; try again in an hour": "walletVoucher.error.incorrect",
  "Selling is suspended": "walletVoucher.error.suspended",
  "Choose a price multiplier in hundredths": "walletVoucher.error.multiplier",
  "Choose a price multiplier within the allowed range": "walletVoucher.error.multiplierRange",
  "The lowest multiplier must not exceed the highest": "walletVoucher.error.multiplierOrder",
  "Invalid text field": "walletVoucher.error.text",
  VOUCHER_REOPEN_STOCK: "walletVoucher.error.stock",
  VOUCHER_HANDED_OFF: "walletVoucher.error.handedOff",
  VOUCHER_HANDOFF_UNCONFIRMED: "walletVoucher.error.unconfirmed",
  VOUCHER_ORDER_LIMIT: "walletVoucher.error.orderLimit",
  VOUCHER_NEW_BUYER_EXPOSURE: "walletVoucher.error.exposure",
  VOUCHER_NO_INDEPENDENT_HANDLER: "walletVoucher.error.handler",
  VOUCHER_BUYER_RESTRICTED: "walletVoucher.error.restricted",
  "valid recipient email required": "walletTransfer.error.email",
  "transfer quote limit reached; try later": "walletTransfer.error.rate",
  "recipient wallet balance limit exceeded": "walletTransfer.error.full",
  "pending transfer already resolved": "walletTransfer.error.resolved",
  "invalid wallet transfer": "walletTransfer.error.invalid",
  "wallet transfer quote not found": "walletTransfer.error.quote",
  "wallet transfer not found": "walletTransfer.error.missing",
  "transfer not found": "walletTransfer.error.missing",
  "wallet transfer idempotency conflict": "walletTransfer.error.duplicate",
  "return not found": "walletTransfer.error.returnMissing",
  "return request changed": "walletTransfer.error.returnChanged",
  "return request changed; reload": "walletTransfer.error.returnChanged",
  "sender balance overflow": "walletTransfer.error.returnLimit",
  WALLET_RETURN_INSUFFICIENT: "walletTransfer.error.returnFunds",
  "top-up rate limit reached": "marketWallet.error.rateUser",
  "top-up IP rate limit reached": "marketWallet.error.rateNetwork",
  "top-up quote rate limit reached": "marketWallet.error.rateQuote",
  "platform wallet cutover has not been approved": "marketWallet.error.disabled",
  "platform wallet top-up is not enabled": "marketWallet.error.disabled",
  "payment channel unavailable": "marketWallet.error.channelDisabled",
  "Binance Pay channel not found": "marketWallet.error.channelDisabled",
  "PerPay unavailable": "marketWallet.error.channelDisabled",
  "unsupported payment method": "marketWallet.error.method",
  "choose an allowed payment method": "marketWallet.error.method",
  "this channel selects the payment method at checkout": "marketWallet.error.hosted",
  "this top-up uses the hosted checkout": "marketWallet.error.hosted",
  "top-up order not found": "marketWallet.error.missing",
  "Binance Pay order not found": "marketWallet.error.missing",
  "top-up not found": "marketWallet.error.missing",
  DUJIAOPAY_ORDER_NOT_FOUND: "marketWallet.error.missing",
  "top-up is already final": "marketWallet.error.final",
  "top-up is not awaiting payment": "marketWallet.error.final",
  "top-up is not awaiting a payment method": "marketWallet.error.final",
  "top-up changed; refresh before stopping payment": "marketWallet.error.changed",
  "top-up changed; refresh its gateway status": "marketWallet.error.changed",
  "payment or gateway state changed; refresh before abandoning": "marketWallet.error.changed",
  "top-up changed; refresh before abandoning": "marketWallet.error.changed",
  "top-up changed during gateway cancellation": "marketWallet.error.changed",
  DUJIAOPAY_CONFLICT: "marketWallet.error.changed",
  "top-up is not eligible for gateway cancellation": "marketWallet.error.notCancelable",
  "DujiaoPay order is not safely cancelable in its current state": "marketWallet.error.notCancelable",
  "Choose a payment method at DujiaoPay before cancellation, or wait for expiry": "marketWallet.error.notCancelable",
  "DujiaoPay cancellation is not confirmed; order remains payable": "marketWallet.error.cancelling",
  "gateway cancellation was already requested; verify its current status": "marketWallet.error.cancelling",
  "DujiaoPay did not confirm cancellation; check the current payment status": "marketWallet.error.cancelling",
  "DujiaoPay order is not bound yet; wait for reconciliation": "marketWallet.error.checking",
  "DujiaoPay create result conflicts with stored order": "marketWallet.error.checking",
  "payment or review evidence prevents closing the top-up": "marketWallet.error.checking",
  "DujiaoPay merchant identity changed before cancellation": "marketWallet.error.checking",
  "top-up idempotency conflict": "marketWallet.error.duplicate",
  DUJIAOPAY_IDEMPOTENCY_CONFLICT: "marketWallet.error.duplicate",
  "PerPay order or configuration changed; refresh before retrying": "marketWallet.error.perpayChanged",
  TOPUP_CIRCUIT_OPEN: "marketWallet.error.circuit",
  TOPUP_AGGREGATE_LIMIT: "marketWallet.error.aggregate",
  "Please retry in five seconds": "marketWallet.error.fast",
  "payment status was checked moments ago": "marketWallet.error.fast",
  MARKET_TOPUP_PENDING_LIMIT: "marketWallet.pendingLimit",
  MARKET_TOPUP_ABANDONED_LIMIT: "marketWallet.abandonedLimit",
  MARKET_TOPUP_REVIEW_LIMIT: "marketWallet.reviewLimit",
  MARKET_TOPUP_CHECKOUT_UNAVAILABLE: "marketWallet.checkoutUnavailable",
  MARKET_TOPUP_PAUSED: "marketWallet.error.topupPaused",
  MARKET_TOPUP_QUOTE_CHANGED: "walletPolicy.quoteExpired",
  PERPAY_AMOUNT_BUSY: "perpay.busy",
  PERPAY_RATE_LIMIT: "perpay.limited",
  PERPAY_UNAVAILABLE: "perpay.unavailable",
  PERPAY_FX_STALE: "perpay.fxStale",
  DUJIAOPAY_RATE_LIMITED: "marketWallet.error.gatewayRateLimited",
  DUJIAOPAY_NO_CAPACITY: "marketWallet.error.gatewayNoCapacity",
  DUJIAOPAY_UNAVAILABLE: "marketWallet.error.gatewayUnavailable",
  DUJIAOPAY_REJECTED: "marketWallet.error.gatewayRejected",
  DUJIAOPAY_AUTH_FAILED: "marketWallet.error.gatewayAuthFailed",
  WALLET_CSV_LIMIT: "walletPage.statement.limit",
  WALLET_TRANSFER_INSUFFICIENT: "walletTransfer.insufficient",
  WALLET_TRANSFER_USER_UNVERIFIED: "walletTransfer.verify",
  WALLET_TRANSFER_RECIPIENT_UNAVAILABLE: "walletTransfer.recipientUnavailable",
  WALLET_TRANSFER_PAUSED: "walletTransfer.paused",
  WALLET_TRANSFER_QUOTE_EXPIRED: "walletTransfer.expired",
  WALLET_TRANSFER_UNRESOLVED: "walletTransfer.error.unresolved",
  password_busy: "auth.password.busy",
  // Raised in the browser, before or after the request itself.
  password_session_changed: "auth.password.sessionChanged",
  financial_device_missing: "walletError.FINANCIAL_DEVICE_MISMATCH",
  "Missing voucher receipt. Retry to check the transaction.": "walletVoucher.error.receipt",
  "Missing redemption amount. Retry to check the receipt.": "walletVoucher.error.receipt",
  "Check the previous reservation before changing its terms.": "walletVoucher.error.previousOrder",
  "Incomplete codes. Flip the card again.": "walletVoucher.error.codesMissing",
  "The handoff could not be confirmed. Check your cards before giving out the codes.": "walletVoucher.error.handoffUnknown",
};

/** Coded refusals that carry figures worth showing. */
function codedErrorText(
  e: ApiError,
  t: (en: string, zh: string) => string,
): string | undefined {
  if (e.code === "VOUCHER_QUESTION_LIMIT") return t("This order already has 10 questions.", "这笔订单已提问 10 次。");
  if (e.code === "VOUCHER_REVERSAL_WINDOW") return t("Report a payment reversal within 365 days of delivery.", "请在交卡后 365 天内报告付款撤回。");
  if (e.code === "VOUCHER_REVERSAL_REPORTED") return t("A reversal was already reported for this order.", "这笔订单已报告过付款撤回。");
  if (e.code === "VOUCHER_DECISION_TOO_EARLY") {
    const { role, dueAt } = e.details ?? {};
    return (role === "buyer" || role === "seller") && typeof dueAt === "string" && Number.isFinite(Date.parse(dueAt))
      ? voucherDecisionWait(role, dueAt, t, e.details?.reversal === true)
      : t("Wait for a reply or the deadline before deciding.", "请等对方回应或期限届满后再裁决。");
  }
  if (e.code === "VOUCHER_REOPEN_BLOCKED") return voucherReopenReason(e.details?.reason, t);
  if (e.code === "VOUCHER_REOPEN_STOCK") {
    const n = e.details?.missingCards, face = e.details?.faceMinor;
    if (typeof n === "number" && typeof face === "number") return t(
      `List ${n} more ${faceLabel(face)} ${n === 1 ? "voucher" : "vouchers"} before delivering.`,
      `先再挂 ${n} 张 ${faceLabel(face)} 的卡，再来交卡。`,
    );
  }
  if (e.code === "VOUCHER_REVEAL_LIMIT") {
    const left = e.details?.remainingMinor;
    return typeof left === "number"
      ? t(
          `Viewing these codes would exceed today's wallet outflow limit; ${money(left)} is left today. Choose fewer cards.`,
          `查看这些卡密将超过钱包当日转出额度（今日还剩 ${money(left)}），请少选几张。`,
        )
      : undefined;
  }
  return undefined;
}

/** Why the account cannot buy: too many unpaid orders pause buying until a
 * stated time; a verified false payment until it is corrected. */
function buyingErrorText(
  e: ApiError,
  t: (en: string, zh: string) => string,
): string | undefined {
  const until = e.details?.until;
  const limit = e.details?.limit;
  if (
    e.code === "VOUCHER_BUYER_RESTRICTED" &&
    e.details?.reason === "unpaid" &&
    typeof until === "string" &&
    typeof limit === "number"
  ) {
    const at = new Date(until).toLocaleString();
    return t(
      `${limit} orders were cancelled or left unpaid within 24 hours. You can buy again after ${at}.`,
      `24 小时内已有 ${limit} 笔订单取消或超时未付款，${at} 后可再下单。`,
    );
  }
  return undefined;
}

function codeText(cause: unknown, code: string, t: Translate) {
  if (code === "PASSWORD_RATE_LIMITED") return passwordLimitText(cause, t);
  if (cause instanceof ApiError && code === "MARKET_TOPUP_AMOUNT_OUT_OF_RANGE") {
    const range = topupBounds(cause.details);
    return range ? t("marketWallet.error.amountOutOfRange", {
      min: formatMinorUsd(range.min), max: formatMinorUsd(range.max),
    }) : t("marketWallet.amountRangeUnavailable");
  }
  if (cause instanceof ApiError && code.startsWith("VOUCHER_")) {
    const localize = (en: string, zh: string) => t("walletVoucher.error.localize", { en, zh });
    const text = buyingErrorText(cause, localize) || codedErrorText(cause, localize);
    if (text) return text;
  }
  if (Object.hasOwn(known, code)) return t(known[code]);
  const key = `walletError.${code}`;
  if (key in messages.en) return t(key as MessageKey);
}

function statusText(status: number, seconds: number, t: Translate) {
  switch (status) {
    case 401: return t("moneyError.login");
    case 403: return t("moneyError.forbidden");
    case 404: return t("moneyError.missing");
    case 409: return t("moneyError.conflict");
    case 400:
    case 422: return t("moneyError.invalid");
    case 429: {
      if (!seconds) return t("moneyError.frequent");
      const time = seconds < 60
        ? t(seconds === 1 ? "moneyError.second" : "moneyError.seconds", { n: seconds })
        : t(seconds === 60 ? "moneyError.minute" : "moneyError.minutes", { n: Math.ceil(seconds / 60) });
      return t("moneyError.retry", { time });
    }
    default: return t(!status || status >= 500 ? "moneyError.service" : "moneyError.unknown");
  }
}

// Only attach the server's display message. Never echo request data, raw
// network exceptions, credentials or account/network identifiers.
function safeOriginal(message: string) {
  return !/password|密码|token|bearer|secret|authorization|@|\b(?:\d{1,3}\.){3}\d{1,3}\b|(?:[\da-f]{0,4}:){2,}[\da-f]{0,4}/i.test(message);
}

/** The optional second line is feedback context, rendered in small type. */
export function moneyErrorText(cause: unknown, t: Translate): string {
  const api = cause instanceof ApiError ? cause : undefined;
  const code = walletErrorCode(cause);
  const message = cause instanceof Error ? cause.message : typeof cause === "string" ? cause : "";
  let text = code && codeText(cause, code, t);
  if (!text && Object.hasOwn(known, message)) text = t(known[message]);
  // A refusal we can explain is not a fault, so it carries no error ID.
  if (text) return text;
  const id = api && api.status >= 500 ? api.errorId : undefined;
  const reference = id && /^[\w-]{1,80}$/.test(id) ? " " + t("moneyError.reference", { id }) : "";
  const reason = statusText(api?.status ?? 0, retrySeconds(cause), t);
  if (!api || !message || !safeOriginal(message)) return reason + reference;
  return t("moneyError.original", { reason, original: message }) + reference;
}
