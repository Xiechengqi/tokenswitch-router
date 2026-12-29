import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { Order, VoucherDisputeDetail } from "@/lib/market-vouchers";
import type { VoucherText } from "@/lib/voucher-text";
import { canAppeal, decisionWait, replyPrompt, VoucherDispute } from "./voucher-dispute";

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
      state: dispute?.decision ? "returned" : "disputed", lateState: null, restricted: true }} />);

  test(`shared dispute and late payment statements in ${zh ? "Chinese" : "English"}`, () => {
    assert.equal(render(null), "");
    const html = render(opened, "handler");
    assert.equal(html, render(opened, "seller"));
    assert.ok(render(opened).includes(replyPrompt({ role: "buyer", dispute: opened, state: "disputed", lateState: null, restricted: false }, t)));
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

  test(`a closed dispute no longer waits for a silent party in ${zh ? "Chinese" : "English"}`, () => {
    const silent = { ...opened, seller: null, buyer: entry("late", "paid") };
    const ruled = render({ ...silent, decision: entry("returned", "finding") });
    assert.match(ruled, zh ? />没有回应</ : />No reply</);
    const confirmed = renderToStaticMarkup(<VoucherDispute t={t} order={{ role: "buyer", dispute: silent,
      state: "cancelled", lateState: "closed", restricted: false, reopenedAs: "next" }} />);
    assert.match(confirmed, zh ? /卖家已确认收款并交卡/ : /seller confirmed payment/);
    assert.doesNotMatch(confirmed, /回应|No reply/);
  });

  test(`each party sees what the handler waits for in ${zh ? "Chinese" : "English"}`, () => {
    const prompt = (dispute: VoucherDisputeDetail, role: Order["role"], state = "disputed", lateState: string | null = null) =>
      replyPrompt({ role, dispute, state, lateState, restricted: false }, t);
    const deadline = new Date(due).toLocaleString();
    const silent = { ...opened, question: null };
    assert.match(prompt(silent, "buyer"), zh ? /付款时间和流水号/ : /transaction ID/);
    assert.ok(prompt(silent, "buyer").includes(deadline));
    assert.equal(prompt(silent, "seller"), "");
    assert.match(prompt({ ...silent, seller: null, sellerDueAt: due }, "seller"), zh ? /收到就交卡/ : /Deliver if/);
    const waiting = zh ? /等你回答/ : /waiting for your answer/;
    const later = { ...entry("askedBoth", "which account?"), at: due };
    assert.match(prompt({ ...opened, question: later }, "seller"), waiting);
    assert.ok(!prompt({ ...opened, question: later }, "seller").includes(deadline));
    assert.match(prompt({ ...opened, question: later, buyerDueAt: null }, "buyer", "expired", "open"), waiting);
    assert.equal(prompt({ ...opened, question: later, seller: { ...later, action: "note" } }, "seller"), "");
    assert.equal(prompt(opened, "handler"), "");
    assert.equal(prompt({ ...opened, question: later }, "seller", "returned"), "");
  });

  test(`decision, appeal and review in ${zh ? "Chinese" : "English"}`, () => {
    const dispute = { ...opened, decision: entry("falsePayment", "original finding"), buyerDueAt: null };
    const order = { dispute, role: "buyer", state: "returned", lateState: null, restricted: true } as const;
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
