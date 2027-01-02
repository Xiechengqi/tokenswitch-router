import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { financeDeskHref, financeDeskLocation, FINANCE_VIEWS } from "@/lib/finance-navigation";
import { interpolate, type MessageKey, type MessageValues } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import { differenceAmounts, presetPeriod, receiptHref, receiptPeriod, zoneLabel, type Receipts } from "@/lib/market-finance-receipts";
import { CaseCounts, totalPayableUnits, unexplainedLoss } from "./market-finance-overview";
import { ReceiptSummary } from "./market-finance-receipts";
import { codeLabel } from "./market-finance-shared";

const period = receiptPeriod("2026-12-01", "2026-12-02", "480")!;
const totals = { count: 1, grossMinor: 1000, creditMinor: 980, feeMinor: 20, reversedMinor: 0 };
const data: Receipts = {
  total: { count: 2, grossMinor: 2000, creditMinor: 1960, feeMinor: 40, reversedMinor: 0 },
  pending: [
    { chain: "binance_pay", currency: "USDC", count: 1, original: "3.75", missing: 0, orders: [] },
    { chain: "tron", currency: "USDT", count: 1, original: null, missing: 1, orders: ["claim"] },
    { chain: "unmatched", currency: "", count: 1, original: null, missing: 1, orders: [] },
  ],
  days: [
    { date: period.to, groups: [
      { chain: "perpay", token: "CNY", currency: "CNY", totals, original: "71.8", missing: 0 },
      { chain: "binance_pay", token: "binance-usdt", currency: "USDT", totals, original: "10", missing: 0 },
    ], costs: [] },
    { date: period.from, groups: [], costs: [{ kind: "cover", count: 3, units: "864000" }] },
  ],
  costs: [{ kind: "cover", count: 3, units: "864000" }, { kind: "shortfall", count: 1, units: "8640" }],
};

test("receipt dates and case filters survive finance links", () => {
  assert.deepEqual(FINANCE_VIEWS.slice(0, 2), ["overview", "receipts"]);
  const url = new URL(receiptHref(period), "https://router.test");
  const q = url.searchParams;
  assert.equal(financeDeskLocation(q).view, "receipts");
  assert.deepEqual(receiptPeriod(q.get("from")!, q.get("to")!, q.get("offset")!), period);
  assert.equal(zoneLabel("480"), "UTC+8");
  assert.equal(zoneLabel("-300,-300,-240"), "UTC-5 / UTC-4");
  assert.equal(receiptPeriod("2026-12-01", "2026-11-30"), null);
  assert.equal(receiptPeriod("2026-09-01", "2026-12-02"), null);
  const now = new Date(2026, 11, 1);
  assert.equal(presetPeriod("yesterday", now).to, "2026-11-30");
  assert.equal(presetPeriod("week", now).from, "2026-11-25");
  assert.equal(presetPeriod("month", now).from, "2026-11-02");
  const cases = new URL(financeDeskHref("cases") + "&code=token_order_mismatch&severity=critical", url);
  assert.deepEqual(financeDeskLocation(cases.searchParams), {
    view: "cases", caseCode: "token_order_mismatch", criticalOnly: true, orderId: null,
  });
});

test("mismatch amounts read as USD and never look equal", () => {
  const pair = (expected: string, actual: string) => differenceAmounts({ kind: "due", expected, actual });
  assert.deepEqual(pair("8640000", "0"), { a: "$1.00", b: "$0.00" });
  assert.deepEqual(pair("8640001", "8640000"), { a: "$1.00 (8640001)", b: "$1.00 (8640000)" });
});

test("payables include unused service and frozen income once, even above Number precision", () => {
  const amounts = {
    walletPostedUnits: "9007199254740993", walletHeldUnits: "100",
    voucherOutstandingUnits: "10", buyerRefundHeldUnits: "20", unusedUnits: "-7",
    sellerPendingUnits: "40", sellerFrozenUnits: "50", uncreditedCoverUnits: "30",
    sellerCreditedUnits: "200", commissionOutstandingUnits: "300",
  };
  assert.equal(totalPayableUnits(amounts), "9007199254741106");
  assert.equal(totalPayableUnits({ ...amounts, walletPostedUnits: "0", unusedUnits: "-127" }), "-7");
});

test("losses stand out only beyond the downtime payments", () => {
  const loss = (ownerLossUnits: string, platformCoverUnits?: string) => unexplainedLoss({ ownerLossUnits, platformCoverUnits });
  assert.ok(loss("8640000", "864000") && loss("8640000"));
  assert.ok(!loss("864000", "864000") && !loss("0", "0") && !loss("0"));
});

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  test(`Client downtime payment cases have their own labels in ${locale}`, () => {
    const label = (code: string) => codeLabel(t, "settings.marketFinance.case.", code);
    assert.equal(label("client_cover_mismatch"), t("settings.marketFinance.case.client_cover_mismatch"));
    assert.equal(label("client_cover_orphan_journal"), t("settings.marketFinance.case.client_cover_orphan_journal"));
  });
  test(`pending receipts precede daily amounts and totals contain only USD in ${locale}`, () => {
    const render = (report: Receipts) => renderToStaticMarkup(<ReceiptSummary data={report} period={period} t={t} owner />);
    const html = render(data);
    const title = t("settings.receipts.pending");
    assert.ok(html.includes(title) && html.indexOf(title) < html.indexOf("<table"));
    assert.ok(html.includes("3.75 USDC") && html.includes("topup=claim"));
    assert.ok(html.includes("code=gateway_orphan_paid_order"));
    assert.ok(html.includes("overflow-x-auto") && html.includes("71.8"));
    assert.ok(html.includes(t("settings.receipts.empty")));
    assert.ok(html.indexOf(period.to) < html.indexOf(period.from));
    const total = html.split(t("settings.receipts.total"))[1];
    assert.ok(total.includes("$20.00") && total.includes("$19.60"));
    assert.doesNotMatch(total, /CNY|USDT|USDC|81\.8/);
    assert.ok(!render({ ...data, pending: [] }).includes(title));
    // Platform costs show apart from the receipt totals, and only when there are any.
    const costs = t("settings.receipts.costs");
    assert.ok(total.indexOf("$19.60") < total.indexOf(costs));
    assert.ok(total.split(costs)[1].includes("$0.10") && total.includes("$0.001"));
    assert.ok(!render({ ...data, costs: [] }).includes(costs));
    // A single day is its own total, so its costs show once.
    const cover = t("settings.receipts.cost.cover");
    assert.equal(render({ ...data, days: [data.days[1]] }).split(cover).length, 2);
  });
  test(`only nonzero case counts link to their list in ${locale}`, () => {
    const render = (open: number, critical: number) => renderToStaticMarkup(
      <CaseCounts open={open} critical={critical} label={t("settings.receipts.critical", { n: critical })} />,
    );
    assert.match(render(12, 3), /view=cases".*>12<.*severity=critical.*3/);
    assert.doesNotMatch(render(12, 0), /severity/);
    assert.doesNotMatch(render(0, 0), /href|amber/);
  });
}
