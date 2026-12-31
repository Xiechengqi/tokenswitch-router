import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "./i18n-all";
import {
  defaultTopupAmount, linkedTopupUnits, remainingTopupMinor, topupFormAmount,
  topupProgress, topupQuoteCoverage, topupTarget, voucherTopup, walletAmountPath, walletTopupNeeds,
} from "./wallet-topup";
import {
  formatWalletUnits,
  formatCnyFen,
  verifiedPerpayCheckoutUrl,
  formatWalletUnitsAsCny,
  parseUsdMinor,
  roundWalletUnits,
  parseNonNegativeUsdMinor,
  parseTopupMinor,
  topupBounds,
  topupCredit,
  topupPayFor,
  payableCheckoutUrl,
  safeCheckoutUrl,
  safeMarketReturnPath,
  shouldResetTopupIdempotency,
  topupDisplayStatus,
  topupCancelAction,
  verifiedPayableCheckoutUrl,
  walletTopupCheckoutHref,
  topupAutoCheckCountdown,
  formatTopupCountdown,
  walletTopupHref,
  suggestedTokenTopupUnits,
  shortfallMinor,
  formatUnitsCentsUp,
  formatUnitsCentsDown,
} from "./market-wallet-money";

test("wallet money display uses integer units even above the JS safe-integer range", () => {
  assert.equal(formatWalletUnits("8640000"), "$1.00");
  assert.equal(formatWalletUnits("17280000"), "$2.00");
  assert.equal(formatWalletUnits("1"), "<$0.000001");
  assert.equal(formatWalletUnits("-8640000"), "−$1.00");
  assert.equal(formatWalletUnits("90071992547409930"), "$10,424,999,137.431704");
  assert.equal(formatWalletUnitsAsCny("8640000", 6_693_100), "≈¥6.6931");
});

test("top-up amount accepts only exact supported cents", () => {
  assert.equal(parseUsdMinor("1.00"), 100);
  assert.equal(parseUsdMinor("1000"), 100_000);
  for (const invalid of ["0.99", "1000.01", "1.001", "1e2", "-1", ".50", "01.00"]) {
    assert.equal(parseUsdMinor(invalid), null, invalid);
  }
});

test("top-up input accepts the full principal range independently of the current fee", () => {
  const bounds = topupBounds({ minCreditMinor: 100, maxCreditMinor: 100_000 });
  assert.deepEqual(bounds, { min: 100, max: 100_000 });
  assert.equal(parseTopupMinor("952.38", bounds!), 95_238);
  assert.equal(parseTopupMinor("952.39", bounds!), 95_239);
  assert.equal(parseTopupMinor("960", bounds!), 96_000);
  assert.equal(parseTopupMinor("1000", bounds!), 100_000);
  assert.equal(parseTopupMinor("$1.00", bounds!), 100);
  for (const invalid of ["1000.01", "0.99", "1.001", "1e2", "-1", ".50", "01.00"]) {
    assert.equal(parseTopupMinor(invalid, bounds!), null, invalid);
  }
  for (const maintenanceFeeBps of [0, 500, 725, 1000, 10_000]) {
    const channel = { minCreditMinor: 100, maxCreditMinor: 100_000, maintenanceFeeBps };
    assert.deepEqual(topupBounds(channel), bounds);
    assert.equal(parseTopupMinor("1000", topupBounds(channel)!), 100_000);
  }
  const customRange = topupBounds({ minCreditMinor: 1000, maxCreditMinor: 5000 })!;
  assert.equal(parseTopupMinor("9.99", customRange), null);
  assert.equal(parseTopupMinor("10", customRange), 1000);
  assert.equal(parseTopupMinor("50", customRange), 5000);
  assert.equal(parseTopupMinor("50.01", customRange), null);
});

test("missing, empty and malformed credit ranges fail closed", () => {
  for (const channel of [null, undefined, {},
    { minCreditMinor: null, maxCreditMinor: null },
    { minCreditMinor: 100 }, { maxCreditMinor: 100_000 },
    { minCreditMinor: "100", maxCreditMinor: 100_000 },
    { minCreditMinor: 100, maxCreditMinor: NaN },
    { minCreditMinor: 100, maxCreditMinor: Infinity },
    { minCreditMinor: 100.1, maxCreditMinor: 100_000 },
    { minCreditMinor: 99, maxCreditMinor: 100_000 },
    { minCreditMinor: 100, maxCreditMinor: 100_001 },
    { minCreditMinor: 200, maxCreditMinor: 100 },
  ]) assert.equal(topupBounds(channel), null);
  // An exactly one-cent-wide feasible interval is not an empty range.
  assert.deepEqual(topupBounds({ minCreditMinor: 100, maxCreditMinor: 100 }), { min: 100, max: 100 });
});

const paymentRange = { min: 100, max: 100_000 };

test("maintenance fees match Rust topup_amounts and topup_bounds, including a half cent", () => {
  for (const [pay, fee, credit] of [[1_000, 50, 950], [100_000, 5_000, 95_000], [110, 6, 104]]) {
    assert.equal(topupCredit(pay, 500), credit);
    assert.equal(pay - topupCredit(pay, 500), fee);
  }
  assert.equal(topupCredit(100, 0), 100);
  assert.equal(topupCredit(101, 5_000), 50);
  assert.equal(topupCredit(100, 10_000), 0);
});

test("the owner's $100 example deducts the maintenance fee from the payment", () => {
  for (const [rateBps, credit] of [[0, 10_000], [500, 9500], [1234, 8766], [10_000, 0]]) {
    assert.equal(topupCredit(10_000, rateBps), credit);
  }
});

test("cashier and payment method hints never promise fee-free or 1:1 credit", () => {
  for (const [locale, catalog] of Object.entries(messages)) {
    for (const [key, text] of Object.entries(catalog)) {
      if (key.startsWith("binancePay.cashier.") || key.startsWith("marketWallet.topupMethodHint.")) {
        assert.doesNotMatch(text, /0\s*手续费|1\s*[:：]\s*1|\b(?:0|no)\s*fees?\b/i, `${locale} ${key}`);
      }
    }
  }
});

test("top-ups cover the credit shortfall or show exactly what the channel maximum buys", () => {
  const pay = (needMinor: number, whole = false, bounds = paymentRange, feeBps = 500) =>
    topupPayFor({ needMinor, feeBps, bounds, whole });
  assert.deepEqual(pay(15_022), { payMinor: 15_813, creditMinor: 15_022, enough: true });
  assert.deepEqual(pay(15_022, true), { payMinor: 15_900, creditMinor: 15_105, enough: true });
  assert.deepEqual(pay(4_942), { payMinor: 5_202, creditMinor: 4_942, enough: true });
  assert.deepEqual(pay(4_942, true), { payMinor: 5_300, creditMinor: 5_035, enough: true });
  assert.deepEqual(pay(10), { payMinor: 100, creditMinor: 95, enough: true });
  assert.deepEqual(pay(97), { payMinor: 102, creditMinor: 97, enough: true });
  assert.deepEqual(pay(120_000), { payMinor: 100_000, creditMinor: 95_000, enough: false });
  assert.deepEqual(pay(4_942, false, paymentRange, 0), { payMinor: 4_942, creditMinor: 4_942, enough: true });
  assert.equal(pay(10, false, paymentRange, 0)?.payMinor, 100);
  assert.equal(pay(100, false, paymentRange, 5_000)?.payMinor, 200);
  const custom = { min: 201, max: 485 };
  assert.equal(pay(10, false, custom)?.payMinor, 201);
  assert.equal(pay(10, true, custom)?.payMinor, 300);
  assert.deepEqual(pay(500, true, custom), { payMinor: 400, creditMinor: 380, enough: false });
  assert.deepEqual(pay(500, false, custom), { payMinor: 485, creditMinor: 461, enough: false });
  assert.equal(pay(100, true, { min: 101, max: 199 }), null);
  assert.equal(pay(100, false, { min: 200, max: 100 }), null);
  assert.equal(pay(100, false, paymentRange, 10_000), null);
  assert.equal(pay(100, false, custom, 9_999), null);
});

test("every shortfall through $20 gets the smallest allowed payment that covers it", () => {
  for (const feeBps of [0, 1, 500, 725, 5_000]) {
    for (const whole of [false, true]) {
      const step = whole ? 100 : 1;
      for (let needMinor = 1; needMinor <= 2_000; needMinor++) {
        const result = topupPayFor({ needMinor, feeBps, bounds: paymentRange, whole });
        assert.ok(result?.enough);
        const { payMinor, creditMinor } = result;
        assert.equal(payMinor % step, 0);
        assert.ok(payMinor >= paymentRange.min && payMinor <= paymentRange.max);
        assert.equal(creditMinor, topupCredit(payMinor, feeBps));
        assert.ok(creditMinor >= needMinor);
        assert.ok(payMinor - step < paymentRange.min || topupCredit(payMinor - step, feeBps) < needMinor);
      }
    }
  }
});

test("only a buyer edit overrides automatic top-ups, until a credit or a new request", () => {
  const needMinor = 4_942;
  const plan = (whole: boolean, feeBps = 500, bounds = paymentRange) =>
    topupPayFor({ needMinor, feeBps, bounds, whole });
  const form = {
    needMinor, plan: plan(false), draft: { value: "25.00" }, request: 1, credited: 0, creating: null,
  };
  assert.equal(topupFormAmount(form), "52.02");
  assert.equal(topupFormAmount({ ...form, plan: plan(true) }), "53.00");
  assert.equal(topupFormAmount({ ...form, plan: plan(false, 0) }), "49.42");
  assert.equal(topupFormAmount({ ...form, plan: plan(false, 500, { min: 100, max: 500 }) }), "5.00");
  assert.equal(topupFormAmount({ ...form, plan: null }), "");
  const draft = { value: "50", request: 1, credited: 0 };
  assert.equal(topupFormAmount({ ...form, draft, plan: plan(true) }), "50");
  assert.equal(topupFormAmount({ ...form, draft: { ...draft, value: "" } }), "");
  assert.equal(topupFormAmount({ ...form, draft, request: 2 }), "52.02");
  const remaining = { ...form, draft, needMinor: 192,
    plan: topupPayFor({ needMinor: 192, feeBps: 500, bounds: paymentRange, whole: false }) };
  assert.equal(topupFormAmount(remaining), "50");
  assert.equal(topupFormAmount({ ...form, draft, credited: 1, refreshingBalance: true }), "",
    "a cashier credit can reach the form before the refreshed balance");
  assert.equal(topupFormAmount({ ...remaining, credited: 1 }), "2.02");
  assert.equal(topupFormAmount({ ...remaining, credited: 1, creating: "50" }), "50");
  assert.equal(topupFormAmount({ ...remaining, creating: "50", refreshingBalance: true }), "50");
  assert.equal(topupFormAmount({ ...form, needMinor: null, plan: null }), "25.00");
  assert.equal(defaultTopupAmount("", paymentRange), "1.00");
  assert.equal(defaultTopupAmount("25.00", paymentRange), "25.00");
  assert.equal(defaultTopupAmount("25.00", { min: 500, max: 1_000 }), "5.00");
});

test("coverage uses the current quote and suggests a change only when it can help", () => {
  const plan = topupPayFor({ needMinor: 4_942, feeBps: 500, bounds: paymentRange, whole: false });
  const paid = { payMinor: 5_000, creditMinor: 4_750 };
  assert.equal(topupQuoteCoverage(null, plan, paid), null);
  assert.equal(topupQuoteCoverage(4_942, plan, null), null);
  assert.deepEqual(topupQuoteCoverage(4_942, plan, paid), { missing: 192, atLimit: false, change: true });
  assert.deepEqual(topupQuoteCoverage(4_942, plan, { ...paid, creditMinor: 4_950 }), { missing: 0, atLimit: false, change: false });
  const capped = topupPayFor({ needMinor: 120_000, feeBps: 500, bounds: paymentRange, whole: false });
  assert.deepEqual(topupQuoteCoverage(120_000, capped, { payMinor: 100_000, creditMinor: 95_000 }),
    { missing: 25_000, atLimit: true, change: false });
  assert.deepEqual(topupQuoteCoverage(120_000, capped, paid), { missing: 115_250, atLimit: false, change: true });
});

test("in-place top-ups follow the live balance, including fractional cents", () => {
  const target = 6_120n * 86_400n + 1n;
  assert.equal(remainingTopupMinor(target, String(1_178n * 86_400n + 1n)), 4_942);
  assert.equal(remainingTopupMinor(target, String(target - 192n * 86_400n)), 192);
  assert.equal(remainingTopupMinor(target, String(target - 1n)), 1);
  assert.equal(remainingTopupMinor(target, String(target)), null);
  assert.equal(remainingTopupMinor(target, String(target + 1n)), null);
});

test("only orders created in this form count towards progress", () => {
  const paid = { id: "one", status: "credited" };
  const other = { id: "other", status: "pending" };
  assert.deepEqual(topupProgress([], [paid]), { credited: 0, state: "idle" });
  assert.deepEqual(topupProgress(["one"], [other]), { credited: 0, state: "waiting" });
  assert.deepEqual(topupProgress(["one", "two"], [paid, { id: "two", status: "verifying" }]),
    { credited: 1, state: "waiting" });
  assert.deepEqual(topupProgress(["one", "two"], [other, paid, { id: "two", status: "credited" }]),
    { credited: 2, state: "arrived" });
});

test("closed top-ups stop waiting without counting as credits, but unlisted orders still wait", () => {
  const paid = { id: "paid", status: "credited" };
  const expired = { id: "old", status: "expired" };
  assert.deepEqual(topupProgress(["old", "paid"], [expired, paid]), { credited: 1, state: "arrived" });
  assert.deepEqual(topupProgress(["cancelled"], [{ id: "cancelled", status: "cancelled" }]),
    { credited: 0, state: "idle" });
  const confirming = {
    id: "stopped", status: "pending",
    buyerView: { state: "confirming", canPay: false, canClose: false, payUntil: null },
  } as const;
  assert.deepEqual(topupProgress(["stopped"], [{ ...confirming, buyerAbandonedAt: "2026-12-31T00:00:00Z" }]),
    { credited: 0, state: "idle" });
  assert.deepEqual(topupProgress(["paid", "new"], [paid]), { credited: 1, state: "waiting" });
});

test("wallet targets wait for a server balance and retain the original goal after partial credit", () => {
  assert.equal(linkedTopupUnits("0.10"), 10n * 86_400n);
  assert.equal(linkedTopupUnits("1200.00"), 120_000n * 86_400n);
  for (const raw of [null, "0", "0.001", "-10", "1e2"]) assert.equal(linkedTopupUnits(raw), null);
  const short = linkedTopupUnits("49.42");
  assert.equal(topupTarget(short, null), null);
  const first = 1_178n * 86_400n + 123n;
  const target = topupTarget(short, String(first));
  assert.equal(target, first + 4_942n * 86_400n);
  assert.equal(remainingTopupMinor(target!, String(first + 4_750n * 86_400n)), 192);
  assert.equal(remainingTopupMinor(target!, String(first + 4_942n * 86_400n)), null);
  assert.equal(topupTarget(86_401n, String(first)), first + 86_401n, "upcoming charges retain sub-cent precision");
});

test("a visible errand supplies the wallet and voucher shortfall until covered or dismissed", () => {
  const wallet = {
    goal: { target: null, shortfall: null }, availableUnits: String(1_178n * 86_400n), fresh: true,
    errand: { requiredUnits: String(16_200n * 86_400n) },
  };
  const needs = walletTopupNeeds(wallet);
  assert.deepEqual(needs, { target: null, goalNeedMinor: null, needMinor: 15_022 });
  assert.equal(walletAmountPath(new URL("https://router.invalid/account/wallet/"), needs.goalNeedMinor), null);
  assert.equal(voucherTopup(needs.needMinor, null).amount, "$150.22");
  assert.equal(walletTopupNeeds({ ...wallet, availableUnits: wallet.errand.requiredUnits }).needMinor, null);
  assert.equal(walletTopupNeeds({ ...wallet, errand: null }).needMinor, null);
});

test("an explicit wallet goal takes priority until covered, then only the form follows the errand", () => {
  const wallet = {
    goal: { target: null, shortfall: linkedTopupUnits("49.42") }, availableUnits: String(1_178n * 86_400n),
    fresh: true, errand: { requiredUnits: String(16_200n * 86_400n) },
  };
  assert.deepEqual(walletTopupNeeds({ ...wallet, fresh: false }), { target: null, goalNeedMinor: 4_942, needMinor: 4_942 });
  const target = 6_120n * 86_400n;
  assert.deepEqual(walletTopupNeeds(wallet), { target, goalNeedMinor: 4_942, needMinor: 4_942 });
  const covered = walletTopupNeeds({ ...wallet, goal: { target, shortfall: null }, availableUnits: String(target) });
  assert.deepEqual(covered, { target, goalNeedMinor: null, needMinor: 10_080 });
  assert.equal(walletAmountPath(new URL("https://router.invalid/account/wallet/?amount=49.42"), covered.goalNeedMinor),
    "/account/wallet/");
});

test("rewriting the remaining credit preserves the task and hash and stops at the same URL", () => {
  const url = new URL("https://router.invalid/account/wallet/?amount=49.42&returnTo=%2Fshare-market%2F#actions");
  assert.equal(walletAmountPath(url, 4_942), null);
  assert.equal(walletAmountPath(url, 192), "/account/wallet/?amount=1.92&returnTo=%2Fshare-market%2F#actions");
  assert.equal(walletAmountPath(url, 192), null);
  assert.equal(walletAmountPath(url, null), "/account/wallet/?returnTo=%2Fshare-market%2F#actions");
  assert.equal(walletAmountPath(url, null), null);
  assert.equal(walletAmountPath(url, 10), "/account/wallet/?returnTo=%2Fshare-market%2F&amount=0.10#actions");
});

test("vouchers show the exact credit needed and promise a saved order only with a way back", () => {
  assert.deepEqual(voucherTopup(4_942, null), { amount: "$49.42", keepOrder: false });
  assert.deepEqual(voucherTopup(10, "/share-market/"), { amount: "$0.10", keepOrder: true });
  assert.deepEqual(voucherTopup(120_000, null), { amount: "$1,200.00", keepOrder: false });
  assert.deepEqual(voucherTopup(null, "/client-market/"), { amount: "", keepOrder: false });
});

test("the wallet makes no order promise even with a return link, while a checkout keeps its order", () => {
  assert.deepEqual(voucherTopup(1_200, "/token-market/?view=keys", false), { amount: "$12.00", keepOrder: false });
  assert.deepEqual(voucherTopup(15_022, "/share-market/", true), { amount: "$150.22", keepOrder: true });
});

test("service dispute resolution can record zero or exact cent refunds", () => {
  assert.equal(parseNonNegativeUsdMinor("0.00"), 0);
  assert.equal(parseNonNegativeUsdMinor("0.01"), 1);
  assert.equal(parseNonNegativeUsdMinor("100.25"), 10_025);
  for (const invalid of ["-0.01", "0.001", "1e2", "90071992547409.92"]) {
    assert.equal(parseNonNegativeUsdMinor(invalid), null, invalid);
  }
});

test("only the official DujiaoPay checkout origin is followed", () => {
  assert.equal(safeCheckoutUrl("https://www.dujiaopay.com/checkout/order"), "https://www.dujiaopay.com/checkout/order");
  for (const invalid of ["http://www.dujiaopay.com/checkout/order", "https://www.dujiaopay.com.evil/checkout/order", "https://dujiaopay.com/checkout/order", "https://pay.dujiaopay.com/checkout/order", "https://evil@www.dujiaopay.com/checkout/order", "https://www.dujiaopay.com:444/checkout/order", "https://www.dujiaopay.com/", "https://www.dujiaopay.com/c/order", "https://www.dujiaopay.com/checkout/order#redirect", "https://www.dujiaopay.com/checkout/order?next=evil", "https://www.dujiaopay.com/checkout/order/other", "https://www.dujiaopay.com/checkout/%2f%2fevil.example", "https://www.dujiaopay.com\\checkout\\order", "javascript:alert(1)"]) {
    assert.equal(safeCheckoutUrl(invalid), null, invalid);
  }
});

test("only a pending order exposes its checkout link", () => {
  const url = "https://www.dujiaopay.com/checkout/ct_once";
  assert.equal(payableCheckoutUrl("pending", url), url);
  for (const status of ["creating", "create_unknown", "verifying", "credited", "expired", "cancelled", "review_required"]) {
    assert.equal(payableCheckoutUrl(status, url), null, status);
  }
  for (const gatewayStatus of ["confirming", "paid", "expired", "canceled", "cancelled", "unknown_gateway_state"]) {
    assert.equal(payableCheckoutUrl("pending", url, gatewayStatus), null, gatewayStatus);
  }
  assert.equal(payableCheckoutUrl("pending", url, "awaiting_payment"), url);
  assert.equal(payableCheckoutUrl("pending", url, "pending"), url);
  assert.equal(payableCheckoutUrl("pending", url, null), null);
  assert.equal(payableCheckoutUrl("pending", url, "awaiting_payment", true), null);
  assert.equal(payableCheckoutUrl("pending", url, "pending", true), null);
});

test("checkout requires a fresh authenticated payable capability", () => {
  const checkout = "https://www.dujiaopay.com/checkout/ct_valid";
  const now = Date.parse("2026-10-20T00:00:00Z");
  const gateway = { gatewayStatus: "pending", canPay: true, selectionDeadline: null, expiresAt: "2026-10-20T00:01:00Z" };
  assert.equal(verifiedPayableCheckoutUrl("pending", checkout, gateway, false, now), checkout);
  assert.equal(verifiedPayableCheckoutUrl("pending", checkout, { ...gateway, canPay: false }, false, now), null);
  assert.equal(verifiedPayableCheckoutUrl("pending", checkout, null, false, now), null);
  assert.equal(verifiedPayableCheckoutUrl("pending", checkout, gateway, false, now + 60_000), null);
  assert.equal(verifiedPayableCheckoutUrl("review_required", checkout, gateway, false, now), null);
  assert.equal(verifiedPayableCheckoutUrl("pending", checkout, gateway, true, now), null);
});

test("checkout navigation stays local and encodes the order ID", () => {
  assert.equal(walletTopupCheckoutHref("order/one?two"), "/wallet-checkout/?topup=order%2Fone%3Ftwo");
});

test("a closed or nonpayable attempt uses a new browser idempotency key", () => {
  const order = { status: "pending", checkoutUrl: "https://www.dujiaopay.com/checkout/ct_old", buyerAbandonedAt: null };
  assert.equal(shouldResetTopupIdempotency(order), false);
  assert.equal(shouldResetTopupIdempotency({ ...order, status: "creating", checkoutUrl: null }), false);
  assert.equal(shouldResetTopupIdempotency({ ...order, checkoutUrl: null }), true);
  assert.equal(shouldResetTopupIdempotency({ ...order, buyerAbandonedAt: "2026-10-20T00:00:00Z" }), true);
  for (const status of ["verifying", "review_required", "credited", "expired", "cancelled"]) {
    assert.equal(shouldResetTopupIdempotency({ ...order, status }), true, status);
  }
});

test("gateway payment states do not collapse to a cancelable local pending label", () => {
  assert.equal(topupDisplayStatus("pending", "awaiting_payment"), "awaiting_payment");
  assert.equal(topupDisplayStatus("pending", "pending"), "gateway_pending");
  assert.equal(topupDisplayStatus("pending", "confirming"), "gateway_confirming");
  assert.equal(topupDisplayStatus("pending", "canceled"), "gateway_canceled");
  assert.equal(topupDisplayStatus("review_required", "pending"), "review_required");
  assert.equal(topupDisplayStatus("pending", "awaiting_payment", true), "buyer_abandoned");
  assert.equal(topupDisplayStatus("pending", "paid", true), "gateway_paid");
});

test("cancel action chooses a verified gateway cancel, local abandon, or an explanation", () => {
  assert.equal(topupCancelAction("pending", { canCancel: true, canAbandon: false }), "gateway_cancel");
  assert.equal(topupCancelAction("pending", { canCancel: false, canAbandon: true }), "abandon");
  assert.equal(topupCancelAction("pending", { canCancel: false, canAbandon: true }, true), "unavailable");
  assert.equal(topupCancelAction("pending", { canCancel: false, canAbandon: false }), "unavailable");
  assert.equal(topupCancelAction("pending", null), "unavailable");
  assert.equal(topupCancelAction("review_required", { canCancel: true, canAbandon: true }), "unavailable");
});

test("auto-check countdown warns before the durable deadline without claiming closure", () => {
  const deadline = "2026-10-20T00:30:00Z";
  const start = Date.parse("2026-10-20T00:00:00Z");
  assert.deepEqual(topupAutoCheckCountdown(deadline, start), { remainingSeconds: 1800, phase: "active" });
  assert.deepEqual(topupAutoCheckCountdown(deadline, start + 25 * 60_000), { remainingSeconds: 300, phase: "soon" });
  assert.deepEqual(topupAutoCheckCountdown(deadline, start + 30 * 60_000), { remainingSeconds: 0, phase: "checking" });
  assert.equal(formatTopupCountdown(300), "05:00");
  assert.equal(formatTopupCountdown(0), "00:00");
  assert.equal(topupAutoCheckCountdown(null, start), null);
  assert.equal(topupAutoCheckCountdown("invalid", start), null);
});

test("wallet recharge links preserve only local Market context", () => {
  assert.equal(
    walletTopupHref("86400", "/share-market/?focus=share-1"),
    "/account/wallet/?amount=0.01&returnTo=%2Fshare-market%2F%3Ffocus%3Dshare-1",
  );
  assert.equal(safeMarketReturnPath("//evil.example/share-market/"), null);
  assert.equal(safeMarketReturnPath("https://evil.example/client-market/"), null);
  assert.equal(safeMarketReturnPath("/admin/"), null);
  assert.equal(safeMarketReturnPath("/token-market/"), "/token-market/");
  assert.equal(safeMarketReturnPath("/token-market/?view=usage"), "/token-market/?view=usage");
  assert.equal(safeMarketReturnPath("/token-market/?view=keys"), "/token-market/?view=keys");
  for (const query of ["returnTo=other", "view=usage&view=usage", "view=audit", "key=abc"]) {
    assert.equal(safeMarketReturnPath("/token-market/?" + query), null);
  }
  assert.equal(safeMarketReturnPath("/client-market/?focusHost=host-1"), "/client-market/?focusHost=host-1");
});

test("the seven-day Token suggestion is a credit target, with the fee applied only in the form", () => {
  const units = suggestedTokenTopupUnits("8640000", "8640000");
  assert.equal(walletTopupHref(units, ""), "/account/wallet/?amount=6.00");
  assert.deepEqual(topupPayFor({ needMinor: shortfallMinor(units), feeBps: 500, bounds: paymentRange, whole: false }),
    { payMinor: 632, creditMinor: 600, enough: true });
});

test("wallet links round the needed credit up to cents without payment limits", () => {
  assert.match(walletTopupHref("86401", "/client-market/"), /amount=0\.02&/);
  assert.match(walletTopupHref("864000000000000", "/client-market/"), /amount=100000000\.00&/);
  assert.equal(walletTopupHref("0", ""), "/account/wallet/");
  assert.equal(walletTopupHref(String(1234n * 86_400n + 1n), ""), "/account/wallet/?amount=12.35");
  assert.equal(walletTopupHref("864000", ""), "/account/wallet/?amount=0.10");
  assert.equal(shortfallMinor(String(90n * 86_400n + 1n)), 91);
});

test("display amounts round to cents in the person's disfavour only when it is safe", () => {
  // Shortfall $0.907165 is shown as $0.91; a balance of $0.092834 as $0.09.
  assert.equal(formatUnitsCentsUp(String(7_837_906n)), "$0.91");
  assert.equal(formatUnitsCentsDown(String(802_086n)), "$0.09");
  assert.equal(formatUnitsCentsUp("0"), "$0.00");
  assert.equal(formatUnitsCentsDown(String(8_640_000n * 1234n), "$", "en-US"), "$1,234.00");
});

test("homepage recharge return paths admit only one safe Share selection without wallet dispatch loops", () => {
  assert.equal(safeMarketReturnPath("/?marketShare=share-1&seatId=seat_2&subscriptionId=sub-3"), "/?marketShare=share-1&seatId=seat_2&subscriptionId=sub-3");
  for (const path of ["/", "/?seatId=s", "/?marketShare=s&topup=t", "/?marketShare=s&amount=5", "/?marketShare=s&voucherOrder=o", "/?marketShare=s&returnTo=%2F", "/?marketShare=s&marketShare=x", "/?marketShare=%2F%2Fevil", "/?marketShare=", "/\\evil/?marketShare=s"]) assert.equal(safeMarketReturnPath(path),null,path);
});

test("rounds wallet units without hiding small amounts", () => {
  assert.equal(roundWalletUnits("9030407", 2), "$1.05");
  assert.equal(roundWalletUnits("9030407", 2, "down"), "$1.04");
  assert.equal(roundWalletUnits("4666", 4), "$0.0005");
  assert.equal(roundWalletUnits("4666", 2), "<$0.01");
  assert.equal(roundWalletUnits("0", 4), "$0.0000");
  assert.equal(roundWalletUnits("-8640000", 2), "−$1.00");
  assert.equal(roundWalletUnits("10800000000", 2), "$1,250.00");
});

test("Alipay displays exact fen and accepts only the order-bound fresh checkout", () => {
  assert.equal(formatCnyFen(7200), "¥72.00");
  assert.equal(formatCnyFen(1), "¥0.01");
  assert.equal(formatCnyFen(-101), "−¥1.01");
  const checkoutOrigin = "https://pay.example.org";
  const checkoutUrl = checkoutOrigin + "/checkout/pct1_" + "a".repeat(43);
  const expiresAt = "2026-12-26T00:01:00Z";
  const order = { status: "pending", buyerAbandonedAt: null, perpay: { review: false, expiresAt } };
  const gateway = { gatewayStatus: "OPEN", canPay: true, payabilityReason: "payable", expiresAt, serverNow: "2026-12-26T00:00:00Z", checkoutOrigin, checkoutUrl };
  assert.equal(verifiedPerpayCheckoutUrl(order, gateway), checkoutUrl);
  assert.equal(safeCheckoutUrl(checkoutUrl), null);
  assert.equal(shouldResetTopupIdempotency({ ...order, checkoutUrl: null }), false);
  for (const raw of [
    checkoutUrl + "?", checkoutUrl + "#", checkoutUrl + "a", checkoutUrl.slice(0, -1),
    checkoutUrl.replace("pay.", "pay.evil."), checkoutUrl.replace("pay.", "other@pay."),
    checkoutUrl.replace("https:", "http:"), checkoutUrl.replace("pct1_", "%70ct1_"),
    checkoutUrl.replace("/checkout", "/other/../checkout"), checkoutUrl.replace("/checkout", "\\checkout"),
    "https://www.dujiaopay.com/checkout/test", checkoutUrl + "\n",
  ]) assert.equal(verifiedPerpayCheckoutUrl(order, { ...gateway, checkoutUrl: raw }), null, raw);
  for (const change of [
    { expiresAt: null }, { serverNow: expiresAt }, { serverNow: "invalid" }, { canPay: false },
    { gatewayStatus: "CLOSED" }, { payabilityReason: "order_changed" }, { checkoutOrigin: undefined },
  ]) assert.equal(verifiedPerpayCheckoutUrl(order, { ...gateway, ...change }), null);
  for (const change of [
    { perpay: null }, { perpay: { review: true, expiresAt } }, { buyerAbandonedAt: expiresAt }, { status: "credited" },
  ]) assert.equal(verifiedPerpayCheckoutUrl({ ...order, ...change }, gateway), null);
});

test("a checkout's deep link survives as the way back from a top-up", () => {
  for (const path of [
    "/share-market/?view=catalog&buy=offer-1&dailyUsd=30&start=now",
    "/share-market/?view=mine&daily=sub-1&adjust=1",
    "/client-market/?focus=install-1&rent=1",
  ]) assert.equal(safeMarketReturnPath(path), path);
});
