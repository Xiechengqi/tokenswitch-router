import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { MarketServiceDisputeControl } from "@/components/dashboard/market-service-dispute-control";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { AdminDispute } from "@/components/settings/market-finance-disputes-panel";
import { incomeText } from "@/lib/earning-settlement";
import { FinancialConfirmCancelled } from "@/lib/financial-confirm";
import { registerMessages } from "@/lib/i18n";
import { interpolate, messages, type AppLocale, type MessageKey, type MessageValues } from "@/lib/i18n-all";
import type { AdminServiceDispute, MarketProviderHold, MarketServiceDispute } from "@/lib/market-wallet-api";
import { disputeText, failedDisputeDecision, refundMinor, validDisputeNote } from "@/lib/service-dispute";
import { DisputeNoteField, ServiceDisputeCard } from "./service-dispute";

const item: MarketServiceDispute = {
  id: "case-1", contractId: "private-contract", serviceName: "North", reasonCode: "seller_reclaim_contested",
  status: "open", resolutionCode: null, buyerNote: "", sellerNote: "", decisionNote: "",
  refundedUnits: "0", refundableUnits: "8640000", createdAt: "2026-12-01T00:00:00Z", resolvedAt: null, version: 1,
};
const closed: MarketServiceDispute = { ...item, status: "resolved", resolvedAt: "2026-12-02T00:00:00Z",
  refundedUnits: "259200", resolutionCode: "reclaim_not_justified" };
const adminItem: AdminServiceDispute = { ...item, buyerEmail: null, sellerEmail: null,
  startedAt: item.createdAt, paidUnits: item.refundableUnits, totalRefundedUnits: "0" };
const translate = (locale: AppLocale) => (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
const render = (dispute: MarketServiceDispute, side?: "buyer" | "seller") =>
  renderToStaticMarkup(<LocaleProvider><ServiceDisputeCard item={dispute} side={side} onSaved={() => {}} /></LocaleProvider>);

test("statements and historical outcomes read naturally in both languages", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const text = (d: MarketServiceDispute) => disputeText(d, locale, translate(locale));
    const empty = zh ? "没有说明" : "No statement";
    assert.equal(text(item).buyer, empty);
    assert.equal(text(item).seller, zh ? "卖家还没回应" : "The seller hasn’t responded yet");
    assert.equal(text(closed).buyer, empty);
    assert.equal(text(closed).seller, empty);
    assert.equal(text(closed).result, zh ? "退给买家 $0.03" : "Refunded $0.03 to the buyer");
    assert.equal(text({ ...closed, refundedUnits: "0" }).result, zh ? "未退款" : "No refund");
    assert.doesNotMatch(text({ ...closed, reasonCode: "old_reason" }).reason, /old_reason/);
    for (const key of ["marketWallet.disputes.buyerHint", "marketWallet.disputes.sellerHint"] as const) {
      assert.match(messages[locale][key], zh ? /不要写密码和 Key/ : /passwords.*keys/i);
    }
  }
});

test("a new dispute and an owner decision both require a bounded statement", () => {
  const opening = renderToStaticMarkup(<LocaleProvider><MarketServiceDisputeControl contractId="lease" /></LocaleProvider>);
  const reason = renderToStaticMarkup(<LocaleProvider>
    <DisputeNoteField side="owner" value="" onChange={() => {}} disabled={false} />
  </LocaleProvider>);
  for (const form of [opening, reason]) {
    assert.match(form, /<textarea[^>]+required/i);
    assert.match(form, /<textarea[^>]+rows="3"/i);
    assert.match(form, /<textarea[^>]+resize-y/);
    assert.doesNotMatch(form, /<textarea[^>]+\bh-9\b/);
    assert.match(form, /minlength="5"/i);
    assert.match(form, /maxlength="1000"/i);
  }
  assert.match(opening, /passwords.*keys/i);
  assert.match(reason, /Decision reason/);
});

test("an open rental dispute links to the buyer's wallet section", () => {
  const html = renderToStaticMarkup(<LocaleProvider>
    <MarketServiceDisputeControl contractId="lease" initiallyOpen />
  </LocaleProvider>);
  assert.match(html, /<a [^>]*href="\/account\/wallet\/#market-buyer-disputes"[^>]*>View status<\/a>/);
  assert.equal(messages["zh-CN"]["marketWallet.disputes.viewStatus"], "查看进展");
});

test("failed decisions keep the draft and retry against the same dispute's latest version and cap", () => {
  const draft = { selected: adminItem, decision: "refund" as const, amount: "0.60", note: "  Outage\nconfirmed  ", confirmed: true };
  const updated = { ...adminItem, version: 2, refundableUnits: "4320000" };
  const other = { ...adminItem, id: "case-2" };
  const rejected = new Error("Refund exceeds the available amount");
  const retry = failedDisputeDecision(draft, rejected, [other, updated]);
  assert.equal(retry.error, rejected);
  assert.deepEqual(retry.draft, { ...draft, selected: updated });
  assert.equal(refundMinor("refund", retry.draft!.amount, retry.draft!.selected.refundableUnits), null);
  const cancelled = failedDisputeDecision(draft, new FinancialConfirmCancelled(), [updated]);
  assert.equal(cancelled.error, undefined);
  assert.deepEqual(cancelled.draft, retry.draft);
  const network = new TypeError("Failed to fetch");
  assert.deepEqual(failedDisputeDecision(draft, network), { draft, error: network });
  assert.deepEqual(failedDisputeDecision(draft, rejected, [other]), { draft: null, error: rejected });
});

test("buyer, seller and owner each see the original violation note once, separate from the seller's response", t => {
  const reclaim = { terminationId: "exit", state: "deciding" as const, capUnits: item.refundableUnits,
    violation: true, sellerNote: "Original <claim>\nline two" };
  const disputed = { ...adminItem, reclaim, sellerNote: "Later response" };
  const owner = renderToStaticMarkup(<LocaleProvider><AdminDispute item={disputed} /></LocaleProvider>);
  for (const html of [render(disputed, "buyer"), render(disputed, "seller"), owner]) {
    assert.equal(html.match(/Original &lt;claim&gt;\nline two/g)?.length, 1);
    assert.match(html, /Later response/);
  }
  assert.doesNotMatch(render({ ...item, reclaim: { ...reclaim, violation: false } }, "buyer"), /Original/);

  // LocaleProvider always starts in English during static rendering.
  t.after(() => registerMessages("en", messages.en));
  for (const locale of ["en", "zh-CN"] as const) {
    registerMessages("en", messages[locale]);
    const html = render({ ...closed, reclaim }, "buyer").replaceAll("&#x27;", "'");
    const zh = locale === "zh-CN";
    assert.match(html, zh ? /收回时写的理由：Original/ : /Reason given for the reclaim: Original/);
    assert.doesNotMatch(html, /卖家说明：|Seller's note:/);
    assert.match(html, zh ? />卖家说明</ : />Seller’s statement</);
    assert.equal(html.match(zh ? /没有说明/g : /No statement/g)?.length, 2);
  }
});

test("automatic reclaim compensation shows the outcome without a statement section", () => {
  const automatic = { ...closed, reasonCode: "seller_reclaim" };
  for (const side of ["buyer", "seller", undefined] as const) {
    const html = render(automatic, side);
    assert.match(html, /Refunded \$0\.03 to the buyer/);
    assert.doesNotMatch(html, /<dl|<textarea|No statement|hasn’t responded/);
    assert.equal(render({ ...closed, reasonCode: "service_quality" }, side).match(/No statement/g)?.length, 2);
  }
});

test("the card shows missing statements, allows one response, and renders notes as text", () => {
  for (const side of ["buyer", "seller"] as const) {
    const html = render(item, side);
    assert.match(html, /<textarea[^>]+maxLength="1000"/i);
    assert.match(html, /passwords.*keys/i);
    assert.match(html, /No statement/);
    assert.match(html, /The seller hasn’t responded yet/);
    assert.doesNotMatch(render({ ...item, reasonCode: "seller_reclaim" }, side), /<textarea/);
    assert.doesNotMatch(render(closed, side), /<textarea|private-contract|reclaim_not_justified/);
  }
  const old = render(closed, "buyer");
  assert.equal(old.match(/No statement/g)?.length, 2);
  assert.doesNotMatch(old, /Decision reason/);
  const admin = render(item);
  assert.match(admin, /No statement/);
  assert.match(admin, /The seller hasn’t responded yet/);
  assert.doesNotMatch(admin, /<textarea/);
  const submitted = { ...item, buyerNote: "<b>offline</b>\nagain", sellerNote: "x".repeat(1000) };
  for (const side of ["buyer", "seller"] as const) {
    const html = render(submitted, side);
    assert.doesNotMatch(html, /<textarea|<b>offline/);
    assert.match(html, /&lt;b&gt;offline&lt;\/b&gt;\nagain/);
    assert.match(html, /whitespace-pre-wrap/);
    assert.match(html, /overflow-wrap:anywhere/);
  }
  assert.match(render({ ...closed, decisionNote: "Confirmed outage" }, "seller"), /Confirmed outage/);
});

test("statement limits count trimmed characters and a refund must be positive and within the cap", () => {
  for (const n of [0, 4, 5, 1000, 1001]) {
    assert.equal(validDisputeNote(" " + "字".repeat(n) + " "), n >= 5 && n <= 1000);
  }
  assert.equal(validDisputeNote("字字字😀"), false);
  for (const amount of ["", "0.00", "-1", "1.01", "0.001"]) {
    assert.equal(refundMinor("refund", amount, item.refundableUnits), null);
  }
  assert.equal(refundMinor("refund", "1.00", item.refundableUnits), 100);
  assert.equal(refundMinor("no_refund", "1.00", item.refundableUnits), 0);
});

test("a frozen service links to the seller's own card and switches to view after a response", () => {
  const hold: MarketProviderHold = { reasonKind: "dispute", reasonRef: item.id, label: "North",
    providerUserId: "seller", heldUnits: "8640000", lots: 2, createdAt: item.createdAt };
  const income = incomeText("zh-CN", translate("zh-CN"), 0);
  const row = income.holds([hold], 0, [item])[0];
  assert.equal(row.title, "North · 买家提出争议");
  assert.equal(row.action, "去回应");
  assert.equal(row.href, "#service-dispute-case-1");
  assert.match(render(item, "seller"), /id="service-dispute-case-1"/);
  assert.equal(income.holds([hold], 0, [{ ...item, sellerNote: "已修复该故障" }])[0].action, "查看");
  assert.equal(income.holds([hold], 0, [])[0].href, undefined);
});
