import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { Listing, Order, VoucherDisputeDetail } from "@/lib/market-vouchers";
import type { VoucherText } from "@/lib/voucher-text";
import { runOrderWrite } from "./voucher-controls";
import { HiddenListing } from "./voucher-inventory";
import { VoucherSales } from "./voucher-sales";
import { VoucherRateNote } from "./voucher-shop";
import {
  BuyerRecord, canAppeal, canReportReversal, decisionWait, replyPrompt, ReversalActions, ReversalReport, VoucherDispute,
} from "./voucher-dispute";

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
  test(`voucher rate notices in the shop and inventory in ${zh ? "Chinese" : "English"}`, () => {
    const usd: Listing = {
      id: "usd", faceMinor: 1000, currency: "USD", method: "PayPal", priceMinor: 1000,
      multiplierBps: 10000, effectiveBps: 10000, stock: 1, sellerTag: "seller", version: 1,
    };
    const shop = (items: Listing[], usdCnyRateMicros: number | null, trading = true) =>
      renderToStaticMarkup(<VoucherRateNote t={t} market={{
        items, next: null, trading, paymentMinutes: 15,
        pricing: { minMultiplierBps: 5000, maxMultiplierBps: 15000, usdCnyRateMicros },
      }} />);
    for (const items of [[], [usd]]) {
      assert.match(shop(items, null), zh
        ? /人民币汇率暂时没有更新，人民币卡密暂不显示，更新后自动恢复。/
        : /CNY vouchers are hidden.*reappear automatically/);
      assert.equal(shop(items, 7_000_000), "");
      assert.equal(shop(items, null, false), "");
    }
    const row = (trading: boolean) => renderToStaticMarkup(
      <HiddenListing t={t} trading={trading} listing={{ ...usd, currency: "CNY", priceMinor: null, hiddenReason: "rate" }} />,
    );
    assert.match(row(true), zh ? /汇率没有更新，暂停出售，更新后自动恢复/ : /Sales are paused.*resume automatically/);
    assert.doesNotMatch(row(false), /汇率|exchange rate/);
  });

  const render = (dispute: VoucherDisputeDetail | null, role: Order["role"] = "buyer") =>
    renderToStaticMarkup(<VoucherDispute t={t} order={{ role, dispute,
      state: dispute?.decision ? "returned" : "disputed", lateState: null, restricted: true }} />);

  test(`seller reversal report and stale order draft in ${zh ? "Chinese" : "English"}`, async () => {
    const now = Date.parse(at);
    const order = { role: "seller", state: "delivered", reversalDeadline: due } as const;
    assert.ok(canReportReversal(order, now));
    assert.equal(canReportReversal(order, Date.parse(due)), false);
    assert.equal(canReportReversal({ ...order, reversalDeadline: null }, now), false);
    assert.equal(canReportReversal({ ...order, state: "paid" }, now), false);
    for (const role of ["buyer", "handler"] as const) {
      assert.equal(canReportReversal({ ...order, role }, now), false);
    }
    const record = (openReversals: number) => renderToStaticMarkup(
      <BuyerRecord record={{ ageDays: 14, bought: 2, openReversals }} t={t} />,
    );
    assert.match(record(0), zh ? /注册 14 天，近 90 天成交 2 笔/ : /14 days ago.*90 days.*2/);
    assert.doesNotMatch(record(0), /text-amber/);
    assert.match(record(1), zh ? /text-amber-800.*1 笔付款撤回正在核对/ : /text-amber-800.*1 payment reversal under review/);

    let draft = "   ";
    const setNote = (note: string) => { draft = note; };
    const form = () => renderToStaticMarkup(
      <ReversalReport note={draft} setNote={setNote} t={t} busy={false} submit={() => {}} />,
    );
    assert.match(form(), /<details[^>]*><summary/);
    assert.doesNotMatch(form(), /<details[^>]* open/);
    assert.match(form(), zh ? /付款被撤回了？.*提交给处理人.*余额追不回来/ : /Was the payment reversed.*Submit for review.*can’t be recovered/);
    assert.match(form(), /<button[^>]*disabled=/);
    setNote("bank reversed the payment");
    const command = { action: "order", orderId: "o", operation: "reversed", note: draft, version: 3 } as const;
    let refreshed = false;
    await runOrderWrite(async (request, _done, options) => {
      assert.deepEqual(request, command);
      assert.equal(options?.scope, "order:o");
      return undefined; // work.run handles a 409 and returns no receipt.
    }, command, setNote, () => assert.fail("A rejected order must not complete"), () => { refreshed = true; });
    assert.ok(refreshed);
    assert.match(form(), /bank reversed the payment/);
    assert.doesNotMatch(form(), /<button[^>]*disabled=/);
    await runOrderWrite(async (_request, done) => {
      const receipt = { id: "o" };
      done?.(receipt);
      return receipt;
    }, { ...command, version: 4 }, setNote, () => {}, assert.fail);
    assert.equal(draft, "");
  });

  test(`reversal review, outcomes and appeal in ${zh ? "Chinese" : "English"}`, () => {
    const current: VoucherDisputeDetail = {
      ...opened, kind: "reversed", seller: entry("reversed", "bank report"), question: null, questionCount: 0,
    };
    const actions = (role: Order["role"], waitId?: string, ready = true) => renderToStaticMarkup(
      <ReversalActions role={role} ready={ready} waitId={waitId} settle={() => {}} resolve={() => {}} t={t} />,
    );
    assert.equal(actions("buyer"), "");
    assert.match(actions("seller"), zh ? /款已补回，结案/ : /Payment received, close case/);
    // Settling cannot be undone, so it waits for the seller's receipt check.
    assert.doesNotMatch(actions("seller"), /<button[^>]*disabled=/);
    assert.match(actions("seller", undefined, false), /<button[^>]*disabled=/);
    const buttons = actions("handler", "deadline").match(/<button[^>]*>/g)!;
    assert.equal(buttons.length, 2);
    assert.match(buttons[0], /disabled=/);
    assert.doesNotMatch(buttons[1], /disabled=/);
    assert.doesNotMatch(actions("handler"), /<button[^>]*disabled=/);
    assert.match(actions("handler"), zh ? /确认撤回，停止购买.*不认可，结案/ : /Confirm reversal.*block purchases.*Dismiss and close/);
    assert.match(decisionWait(current, t).text, zh ? /才能确认撤回/ : /confirm the reversal/);
    for (const role of ["buyer", "seller", "handler"] as const) {
      const order = { role, state: "delivered", lateState: null, restricted: false, dispute: current };
      const view = (dispute: VoucherDisputeDetail) => renderToStaticMarkup(
        <VoucherDispute order={{ ...order, dispute, restricted: dispute.decision?.action === "reversalConfirmed" && !dispute.review }} t={t} />,
      );
      const html = view(current);
      assert.match(html, zh ? /报告付款撤回/ : /Payment reversal reported/);
      assert.match(html, /bank report/);
      assert.doesNotMatch(html, /卖家已确认收款并交卡|seller confirmed payment/);
      assert.equal(html.includes(zh ? "请补付给卖家" : "pay the seller again"), role === "buyer");
      for (const action of ["reversalConfirmed", "reversalDismissed", "reversalSettled"]) {
        const dispute = { ...current, decision: entry(action, action === "reversalSettled" ? "" : "finding"), buyerDueAt: null };
        const result = view(dispute);
        assert.doesNotMatch(result, /补付给卖家|pay the seller again|归还卖家|returned to the seller|refund/);
        assert.equal(canAppeal({ ...order, dispute, restricted: true }), role === "buyer" && action === "reversalConfirmed");
        assert.equal(canAppeal({ ...order, dispute }), false);
        if (action === "reversalSettled") assert.match(result, zh ? /款已补回/ : /received the replacement payment/);
        if (action === "reversalDismissed") assert.match(result, zh ? /未认定付款撤回/ : /reversal dismissed/);
        if (action !== "reversalConfirmed") continue;
        assert.match(result, zh ? /已确认付款撤回.*不能再买卡密/ : /reversal confirmed.*no longer buy vouchers/);
        const appealed = { ...dispute, appeal: entry("appealed", "bank proof") };
        assert.equal(canAppeal({ ...order, dispute: appealed, restricted: true }), false);
        assert.match(view(appealed), zh ? /买家申诉，待复核/ : /appeal awaiting review/);
        assert.match(view({ ...appealed, review: entry("upheld", "reason") }), zh ? /维持原判/ : /Decision upheld/);
        assert.match(view({ ...appealed, review: entry("clearRestriction", "reason") }), zh ? /限制已解除/ : /restriction cleared/);
      }
    }
  });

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

// Exercise the component's handlers and effect cleanup without a browser.
for (const locale of ["zh-CN", "en"]) {
  test(`monthly sales, month changes, retry and CSV in ${locale}`, async (ctx) => {
    const zh = locale === "zh-CN";
    const state: unknown[] = [];
    let slot = 0, revision = 0;
    let deps: unknown[] = [], cleanup: (() => void) | undefined;
    ctx.mock.method(Date, "now", () => Date.parse("2026-01-02T00:00:00Z"));
    ctx.mock.method(React, "useContext", () => ({ locale }));
    ctx.mock.method(React, "useCallback", (fn: unknown) => fn);
    ctx.mock.method(React, "useState", (initial: unknown) => {
      const i = slot++;
      if (!(i in state)) state[i] = initial;
      return [state[i], (next: unknown) => { state[i] = next; }];
    });
    ctx.mock.method(React, "useEffect", (effect: () => () => void, next: unknown[]) => {
      if (next.some((value, i) => value !== deps[i])) {
        cleanup?.();
        deps = next;
        cleanup = effect();
      }
    });
    const requests: { url: string; signal: AbortSignal; reply: (r: Response) => void }[] = [];
    ctx.mock.method(globalThis, "fetch", (url: string, init: RequestInit) =>
      new Promise<Response>((reply) => requests.push({ url, signal: init.signal!, reply })));
    const flush = () => new Promise<void>((resolve) => setImmediate(resolve));
    type Field = { children?: React.ReactNode; onChange?: (e: { target: { value: string } }) => void; onPress?: () => void };
    const fields = (node: React.ReactNode): Field[] => React.Children.toArray(node).flatMap((child) =>
      React.isValidElement<Field>(child) ? [child.props, ...fields(child.props.children)] : []);
    let controls: Field[];
    const render = () => {
      slot = 0;
      const node = VoucherSales({ revision });
      controls = fields(node);
      return renderToStaticMarkup(node);
    };
    const select = (value: string) => {
      controls.find((field) => field.onChange)!.onChange!({ target: { value } });
      return render();
    };
    const months = ["2025-12", "2025-11"];
    const usd = { currency: "USD", method: "PayPal", orders: 1, quantity: 1, faceMinor: 1000,
      totalMinor: 850, unrecoveredOrders: 0, unrecoveredMinor: 0 };
    const load = async (month: string, totals: typeof usd[], active = months) => {
      const request = requests.at(-1)!;
      assert.equal(request.url, "/v1/market-wallet/voucher-sales?month=" + month);
      request.reply(Response.json({ month, months: active, totals }));
      await flush();
      return render();
    };
    render();
    assert.equal(await load("2026-01", [], []), "");
    revision++;
    render();
    assert.match(await load("2026-01", []), zh ? /这个月还没有卖出。/ : /No sales this month/);
    select("2025-12");
    const single = await load("2025-12", [usd]);
    assert.match(single, zh ? /每月卖出.*应收.*\$8\.50.*1 单 · 1 张 · 面额 \$10\.00/ : /Monthly sales.*Amount due.*\$8\.50.*1 order · 1 voucher/);
    assert.doesNotMatch(single, /PayPal|amber|¥/);

    assert.doesNotMatch(select("2025-11"), /\$8\.50/);
    const stale = requests.at(-1)!;
    select("2026-01");
    assert.ok(stale.signal.aborted);
    requests.at(-1)!.reply(Response.json({}, { status: 500 }));
    await flush();
    assert.match(render(), zh ? /重试/ : /Retry/);
    controls!.find((field) => field.children === (zh ? "重试" : "Retry"))!.onPress!();
    render();
    const both = await load("2026-01", [
      usd, { ...usd, method: "Bank", orders: 2, quantity: 3, faceMinor: 3000, totalMinor: 1500, unrecoveredOrders: 1, unrecoveredMinor: 1000 },
      { ...usd, currency: "CNY", totalMinor: 7200 },
    ], ["2026-01", ...months]);
    assert.match(both, /\$13\.50.*PayPal \$8\.50.*Bank \$5\.00.*text-amber-800.*¥72\.00/);
    assert.match(both, zh ? /3 单 · 4 张 · 面额 \$40\.00.*另有 1 单付款被撤回，\$10\.00 未收回，没有算进来。/ : /3 orders · 4 vouchers.*1 payment was reversed.*\$10\.00/);
    stale.reply(Response.json({ month: "2025-11", months, totals: [usd] }));
    await flush();
    assert.match(render(), /\$13\.50/);

    const link = { href: "", download: "", click() {} };
    Object.defineProperty(globalThis, "document", { configurable: true, value: { createElement: () => link } });
    try {
      const pending = controls!.find((field) => field.onPress)!.onPress!();
      assert.match(render(), /<button[^>]*disabled=/);
      await pending;
      assert.equal(link.href, `/v1/market-wallet/voucher-sales.csv?month=2026-01&locale=${locale}`);
      assert.doesNotMatch(render(), /<button[^>]*disabled=/);
    } finally {
      Reflect.deleteProperty(globalThis, "document");
      cleanup?.();
    }
  });
}
