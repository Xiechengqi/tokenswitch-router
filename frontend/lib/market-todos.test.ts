import assert from "node:assert/strict";
import test from "node:test";
import { consequence, latestNotificationTime, notificationBadge, notificationSeenAt, ownerHoldHref, parseMarketTodos, todoHref, type MarketTodos } from "./market-todos";
import { financeDeskHref, financeDeskLocation } from "./finance-navigation";
import { notificationHref, type UserNotification } from "./user-notifications";

test("owner alerts reach the claim queues, termination desk and selected voucher order", () => {
  const id = "f".repeat(48);
  const base: UserNotification = { id: "a", category: "system", eventKind: "operator_alert_firing",
    objectKind: "incident", objectId: "case", payload: {}, readAt: null, createdAt: "" };
  const href = (kind: string, actionPath: string) => notificationHref({ ...base, payload: { kind, actionPath } });
  for (const [kind, market, actionPath] of [
    ["market_token_dispute", "token", "/token-market/?view=manage&tab=risk#tm-claims"],
    ["market_share_daily_claim", "share", "/share-market/?view=manage#daily-claims-0"],
    ["market_client_compensation_dispute", "client", "/operations/?section=finance&view=client-terminations"],
    ["market_client_compensation_dispute_overdue", "client", "/operations/?section=finance&view=client-terminations"],
  ] as const) {
    assert.equal(href(kind, actionPath), todoHref({ kind: market === "client" ? "owner_terminations" : "owner_claims",
      market, objectId: "", label: "" }));
  }
  const url = href("market_voucher_dispute", "/operations/?section=finance&view=vouchers&voucherOrder=" + id);
  assert.equal(url, financeDeskHref("vouchers", id));
  assert.deepEqual(financeDeskLocation(new URL(url, "https://router.test").searchParams), { view: "vouchers", orderId: id });
  for (const kind of ["market_binance_possible_refund", "market_topup_payment_reported"]) {
    assert.equal(notificationHref({ ...base, eventKind: "operator_alert_resolved",
      payload: { kind, orderId: "t1", actionPath: "/settings/" } }), "/metrics/?tab=alerts&incident=case");
  }
});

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

test("the dot needs an unread notice strictly newer than the last open, behind any tasks", () => {
  const old = { createdAt: "2026-12-01T09:00:00Z", readAt: null };
  const recent = { createdAt: "2026-12-01T09:00:00.001Z", readAt: null };
  const seen = Date.parse(old.createdAt);
  assert.equal(notificationBadge(0, 0, [old]), null);
  assert.equal(notificationBadge(0, 1, [old]), "dot");
  assert.equal(notificationBadge(0, 1, [old], seen), null);
  assert.equal(notificationBadge(0, 2, [old, recent], seen), "dot");
  assert.equal(notificationBadge(0, 1, [{ ...recent, readAt: recent.createdAt }, old], seen), null);
  assert.equal(notificationBadge(4, 2, [recent, old], seen), "4");
  assert.equal(notificationBadge(4, 1, [old], seen), "4");
  assert.equal(latestNotificationTime(seen, [old, recent]), seen + 1);
  assert.equal(latestNotificationTime(seen + 1, [old]), seen + 1);
  assert.equal(latestNotificationTime(seen, []), seen);
});

test("the bell saves the newest creation time per account and survives blocked storage", () => {
  const recent = { createdAt: "2026-12-03T00:00:00Z", readAt: "2026-12-04T00:00:00Z" };
  const old = { createdAt: "2026-12-01T00:00:00Z", readAt: null };
  const latest = Date.parse(recent.createdAt);
  const values = new Map<string, string>();
  const store = () => ({
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
  });
  assert.equal(notificationSeenAt("first", [old, recent], store), latest);
  assert.equal(notificationSeenAt("second", [], store), 0);
  assert.equal(notificationSeenAt("first", [old], store), latest);
  assert.deepEqual([...values.values()], [String(latest)]);
  const blocked = () => { throw new Error("Storage unavailable"); };
  const full = () => ({ ...store(), setItem: blocked });
  assert.equal(notificationSeenAt("third", [old], blocked), Date.parse(old.createdAt));
  assert.equal(notificationSeenAt("third", [recent], full), latest);
  assert.equal(notificationSeenAt("third", [], blocked), latest);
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

test("pending supplier prices show the count and survive an unknown task", async () => {
  const { messages, interpolate } = await import("./i18n-all");
  const task = { kind: "owner_supplier_prices", market: "token", objectId: "pending", label: "3 个模型待定价", count: 3 } as const;
  const page = { total: 2, items: [{ kind: "future_task" }, task] } as MarketTodos;
  assert.deepEqual(parseMarketTodos(page), { total: 1, items: [task] });
  assert.equal(todoHref(task), "/settings/?section=model_prices&status=unpriced");
  const action = `notificationCenter.todo.action.${task.kind}` as const;
  const effect = `notificationCenter.todo.effect.${consequence[task.kind]}` as const;
  assert.equal(interpolate(messages["zh-CN"][action], task), "有 3 个模型待定价");
  assert.equal(interpolate(messages.en[action], task), "Models awaiting pricing · 3");
  assert.match(messages["zh-CN"][effect], /买家.*无法.*购买/);
  assert.match(messages.en[effect], /Buyers.*purchase/);
  assert.throws(() => parseMarketTodos({ total: 1, items: [{ ...task, amountUnits: "x" }] }));
});

test("past notifications newer than the last open do not trigger the dot", () => {
  const seenAt = Date.parse("2027-01-01T00:00:00Z");
  const past = { ended: true, readAt: null, createdAt: "2027-01-01T00:00:02Z" };
  const old = { ended: false, readAt: null, createdAt: "2026-12-31T23:59:59Z" };
  const recent = { ended: false, readAt: null, createdAt: "2027-01-01T00:00:01Z" };
  assert.equal(notificationBadge(0, 0, [past], seenAt), null);
  assert.equal(notificationBadge(0, 1, [past, old], seenAt), null);
  assert.equal(notificationBadge(0, 1, [past, recent], seenAt), "dot");
  assert.equal(notificationBadge(0, 1, [past], 0), "dot");
  assert.equal(notificationBadge(1, 1, [past, recent], seenAt), "1");
});

test("the owner opens each seller hold where it is decided, not on the seller's page", () => {
  assert.equal(ownerHoldHref({ reasonKind: "claim", market: "share" }), "/share-market/?view=manage#daily-claims-0");
  assert.equal(ownerHoldHref({ reasonKind: "claim", market: "token" }), "/token-market/?view=manage&tab=risk#tm-claims");
  assert.equal(ownerHoldHref({ reasonKind: "review" }), "/token-market/?view=manage&tab=risk");
  assert.equal(ownerHoldHref({ reasonKind: "dispute" }), "/operations/?section=finance&view=disputes");
  assert.equal(ownerHoldHref({ reasonKind: "manual" }), undefined);
});
