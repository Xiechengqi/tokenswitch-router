import assert from "node:assert/strict";
import test from "node:test";
import { consequence, notificationBadge, todoHref } from "./market-todos";
import { financeDeskHref, financeDeskLocation } from "./finance-navigation";

test("a possible refund opens only its top-up on the finance desk", () => {
  const url = new URL(financeDeskHref("cases", "credited-1"), "https://router.test");
  assert.deepEqual(financeDeskLocation(url.searchParams), { view: "cases", orderId: "credited-1" });
  url.searchParams.set("topup", "../other");
  assert.equal(financeDeskLocation(url.searchParams).orderId, null);
});

test("the badge counts work even after marking everything read", () => {
  assert.equal(notificationBadge(3, 108), "3");
  assert.equal(notificationBadge(3, 0), "3");
  assert.equal(notificationBadge(100, 0), "99+");
  assert.equal(notificationBadge(0, 85), "dot");
  assert.equal(notificationBadge(0, 0), null);
});

test("the bell links to the acting party's workspace and encodes object IDs", () => {
  const item = { market: "voucher", objectId: "a/b", label: "" } as const;
  assert.equal(todoHref({ ...item, kind: "voucher_pay" }), "/vouchers/?view=mine&order=a%2Fb");
  assert.equal(todoHref({ ...item, kind: "voucher_deliver" }), "/vouchers/?view=selling&order=a%2Fb");
  assert.equal(todoHref({ ...item, kind: "voucher_late" }), "/vouchers/?view=selling&order=a%2Fb");
  assert.equal(todoHref({ ...item, kind: "owner_claims", market: "token" }), "/token-market/?view=manage&tab=risk#tm-claims");
  assert.equal(todoHref({ ...item, kind: "owner_terminations", market: "client" }), "/operations/?section=finance&view=client-terminations");
  assert.equal(todoHref({ ...item, kind: "token_claim", market: "token" }), "/token-market/?view=selling&claim=a%2Fb");
  assert.equal(todoHref({ ...item, kind: "daily_confirm", market: "share" }), "/share-market/?view=mine&daily=a%2Fb");
  assert.equal(todoHref({ ...item, kind: "pool_bind", market: "share" }), "/share-market/?view=pools&pool=a%2Fb");
});

test("overdue top-up alerts cover both confirmation waits and manual reviews", async () => {
  const { messages } = await import("./i18n-all");
  for (const locale of ["zh-CN", "en"] as const) {
    const label = messages[locale]["settings.marketFinance.staleTopupReviews"];
    assert.match(label, /\{count\}/);
    assert.doesNotMatch(label, /24/);
    assert.ok(messages[locale]["settings.marketFinance.caseDetail.paid_amount_missing"]);
    assert.ok(messages[locale]["settings.marketFinance.caseDetail.paid_confirmations_low"]);
  }
});

test("the source task opens custom sources in settings with a bilingual count", async () => {
  const { messages, interpolate } = await import("./i18n-all");
  const task = { kind: "owner_sources", market: "token", objectId: "token", label: "", count: 3 } as const;
  assert.equal(todoHref(task), "/token-market/?view=manage&tab=settings#tm-custom");
  const action = `notificationCenter.todo.action.${task.kind}` as const;
  const effect = `notificationCenter.todo.effect.${consequence[task.kind]}` as const;
  assert.equal(interpolate(messages["zh-CN"][action], task), "3 个自定义来源等你核验或快到期");
  assert.equal(interpolate(messages.en[action], task), "Custom sources awaiting review or expiring soon · 3");
  assert.equal(messages["zh-CN"][effect], "核验到期后停止接单");
  assert.equal(messages.en[effect], "Orders stop when verification expires");
});

test("the missing price task opens model settings and explains the stop in both languages", async () => {
  const { messages, interpolate } = await import("./i18n-all");
  const task = { kind: "owner_prices", market: "token", objectId: "token", label: "", count: 2 } as const;
  assert.equal(todoHref(task), "/token-market/?view=manage&tab=settings#tm-products");
  const action = `notificationCenter.todo.action.${task.kind}` as const;
  const effect = `notificationCenter.todo.effect.${consequence[task.kind]}` as const;
  assert.equal(interpolate(messages["zh-CN"][action], task), "2 个已开放的模型缺官方价，已停售");
  assert.equal(interpolate(messages.en[action], task), "Sales paused for published models without a list price · 2");
  assert.match(messages["zh-CN"][effect], /模型与售价/);
  assert.match(messages.en[effect], /Models and prices/);
});
