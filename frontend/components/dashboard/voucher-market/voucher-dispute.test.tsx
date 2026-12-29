import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { Order, VoucherDisputeDetail } from "@/lib/market-vouchers";
import type { VoucherText } from "@/lib/voucher-text";
import { canAppeal, decisionWait, VoucherDispute } from "./voucher-dispute";

const at = "2026-12-28T14:00:00Z";
const due = "2026-12-29T14:00:00Z";
const entry = (action: string, note: string) => ({ action, note, at });
const opened: VoucherDisputeDetail = {
  kind: "disputed", openedBy: "seller", openedAt: at, seller: entry("disputed", "no transfer"),
  buyer: null, question: entry("askedBuyer", "transaction ID?"), questionCount: 1,
  buyerDueAt: due, sellerDueAt: null, decision: null, appeal: null, review: null,
};

for (const zh of [true, false]) {
  const t: VoucherText = (en, cn) => zh ? cn : en;
  const render = (dispute: VoucherDisputeDetail | null, role: Order["role"] = "buyer") =>
    renderToStaticMarkup(<VoucherDispute t={t} order={{ role, dispute,
      state: dispute?.decision ? "returned" : "disputed", restricted: true }} />);

  test(`shared dispute and late payment statements in ${zh ? "Chinese" : "English"}`, () => {
    assert.equal(render(null), "");
    const html = render(opened);
    assert.equal(html, render(opened, "seller"));
    assert.equal(html, render(opened, "handler"));
    assert.match(html, zh ? /还没有回应/ : /No reply yet/);
    assert.match(html, zh ? /处理人问买家/ : /question for the buyer/);
    assert.ok(html.includes("transaction ID?") && html.includes("no transfer") && html.includes(at));
    assert.match(render({ ...opened, openedBy: "system", kind: "escalated" }), zh ? /系统/ : /System/);
    const long = "8".repeat(800);
    const late = render({ ...opened, kind: "late", openedBy: "buyer", buyer: entry("late", long) });
    assert.match(late, zh ? /迟到付款/ : /Late payment/);
    assert.ok(late.includes(long) && late.includes("wrap-anywhere"));
    const wait = decisionWait(opened, t);
    assert.ok(!wait.seller && wait.buyer && wait.text.includes(new Date(due).toLocaleString()));
    assert.match(wait.text, zh ? /买家还没回应/ : /buyer hasn't replied/);
    const seller = decisionWait({ ...opened, buyerDueAt: null, sellerDueAt: due }, t);
    assert.ok(seller.seller && !seller.buyer);
    assert.match(seller.text, zh ? /卖家还没回应/ : /seller hasn't replied/);
    assert.equal(decisionWait({ ...opened, buyerDueAt: null }, t).text, "");
  });

  test(`decision, appeal and review in ${zh ? "Chinese" : "English"}`, () => {
    const dispute = { ...opened, decision: entry("falsePayment", "original finding"), buyerDueAt: null };
    const order = { dispute, role: "buyer", state: "returned", restricted: true } as const;
    assert.equal(canAppeal(order), true);
    assert.equal(canAppeal({ ...order, restricted: false }), false);
    assert.equal(canAppeal({ ...order, role: "seller" }), false);
    const html = render(dispute);
    assert.ok(html.includes("original finding") && html.indexOf("original finding") < html.indexOf("no transfer"));
    assert.match(html, zh ? /平台没有经手.*联系卖家退款/ : /did not handle.*ask the seller for a refund/);
    assert.doesNotMatch(render(dispute, "seller"), /联系卖家退款|ask the seller/);
    assert.match(html, zh ? /卡密和款项不变/ : /Vouchers and money stay unchanged/);
    const appealed = { ...dispute, appeal: entry("appealed", "new proof") };
    assert.equal(canAppeal({ ...order, dispute: appealed }), false);
    assert.match(render(appealed), zh ? /买家申诉，待复核/ : /appeal awaiting review/);
    for (const action of ["upheld", "clearRestriction"]) {
      const reviewed = { ...appealed, review: entry(action, "review finding") };
      assert.equal(canAppeal({ ...order, dispute: reviewed }), false);
      const result = render(reviewed);
      for (const note of ["original finding", "new proof", "review finding"]) assert.ok(result.includes(note));
      assert.match(result, action === "upheld" ? /维持原判|Decision upheld/ : /限制已解除|restriction cleared/);
    }
  });
}
