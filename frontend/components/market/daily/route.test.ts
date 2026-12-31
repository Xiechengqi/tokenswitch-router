import assert from "node:assert/strict";
import test from "node:test";
import { WHOLE } from "./model";
import { shareDailyHref, shareMarketHref, shareMarketTenantHref } from "@/lib/dashboard-nav";
import { buyDeepLinkOf, isSeatLink, marketTarget, offerParams, poolParams, takeIntent, viewOf } from "./route";

const at = (href: string) => new URL(href, "https://router.test").searchParams;

test("links to rented seats still open the seat pages", () => {
  for (const href of [
    shareMarketTenantHref("sub-1"),
    shareMarketHref({ workspace: "selling", shareId: "s", seats: true }),
    "/share-market/?terminationId=t",
    "/share-market/?view=audit",
    "/share-market/?view=rented",
  ])
    assert.equal(isSeatLink(at(href)), true, href);
  for (const href of ["/share-market/", shareMarketTenantHref(), shareMarketHref({ workspace: "selling", shareId: "s" }), shareDailyHref("mine", "sds_1")])
    assert.equal(isSeatLink(at(href)), false, href);
});

test("every link lands on its tab", () => {
  assert.equal(viewOf(at("/share-market/")), "catalog");
  assert.equal(viewOf(at(shareMarketTenantHref())), "mine");
  assert.equal(viewOf(at(shareDailyHref("mine", "sds_1"))), "mine");
  assert.equal(viewOf(at(shareDailyHref("selling", "sds_1"))), "selling");
  assert.equal(viewOf(at("/share-market/?view=manage")), "manage");
  assert.equal(viewOf(at("/share-market/?view=pools")), "pools");
  assert.equal(viewOf(at("/share-market/?view=unknown")), "catalog");
});

test("buy deep links parse amount and start exactly", () => {
  assert.deepEqual(
    buyDeepLinkOf(at("/share-market/?view=catalog&buy=offer-1&dailyUsd=30&start=next")),
    { offerId: "offer-1", dailyUsd: 30, start: "next" },
  );
  for (const href of [
    "/share-market/?view=catalog&buy=offer-1&dailyUsd=30&start=later",
    "/share-market/?view=catalog&buy=offer-1&dailyUsd=30",
    "/share-market/?view=catalog&buy=../x&dailyUsd=30&start=now",
    "/share-market/?view=catalog&buy=offer-1&dailyUsd=abc&start=now",
  ]) assert.equal(buyDeepLinkOf(at(href)), null, href);
});

test("weekly links keep their term through login, reload and top-up", () => {
  const shared = offerParams({ id: "sdo_1", whole: false }, 30, 7);
  assert.equal(marketTarget(new URLSearchParams(shared)).days, 7);
  shared.set("intent", "buy");
  const intent = takeIntent(shared);
  assert.ok(intent?.action === "buy" && intent.days === 7);
  assert.equal(marketTarget(shared).days, 7);
  assert.equal(buyDeepLinkOf(at("/share-market/?view=catalog&buy=sdo_1&dailyUsd=30&days=7&start=now"))?.days, 7);
  assert.equal(marketTarget(offerParams({ id: "sdo_2", whole: true }, 30, 7)).days, 30);
  assert.equal(marketTarget(at("/share-market/?offer=a&dailyUsd=30&days=14")).days, 30);
});

test("shared addresses locate one item without opening a dialog", () => {
  const group = poolParams("sdg_123");
  assert.equal(group.toString(), "view=pools&pool=sdg_123");
  assert.equal(marketTarget(group).pool, "sdg_123");
  assert.equal(takeIntent(group), null);
  const offer = offerParams({ id: "sdo_1", whole: false }, 60);
  assert.equal(offer.toString(), "offer=sdo_1&dailyUsd=60");
  assert.equal(marketTarget(offer).offer, "sdo_1");
  assert.equal(takeIntent(offer), null);
  for (const id of ["", "../x", "a/b", "<script>", "x y", "x".repeat(257)]) {
    assert.equal(marketTarget(poolParams(id)).pool, undefined);
    const bad = offerParams({ id, whole: false }, 30);
    bad.set("intent", "buy");
    assert.equal(marketTarget(bad, []).gone, false);
    assert.equal(takeIntent(bad), null);
  }
  for (const amount of ["-5", "30x", "30.5", "31", "100005"]) {
    offer.set("dailyUsd", amount);
    assert.equal(marketTarget(offer).offer, undefined);
  }
});

test("a guest press survives a login reload and is consumed once, leaving the public address", () => {
  for (const [action, params] of [
    ["join", poolParams("sdg_1")],
    ["buy", offerParams({ id: "sdo_1", whole: false }, 60)],
    ["trial", offerParams({ id: "sdo_1", whole: false }, 60)],
    ["buy", offerParams({ id: "sdo_2", whole: true }, 60)],
  ] as const) {
    const original = params.toString();
    params.set("intent", action);
    const signedIn = new URLSearchParams(params.toString());
    const intent = takeIntent(signedIn);
    assert.ok(intent);
    assert.equal(intent.action, action);
    if (intent.action === "join") assert.equal(intent.pool, "sdg_1");
    else assert.equal(intent.dailyUsd, intent.whole ? WHOLE : 60);
    assert.equal(signedIn.toString(), original);
    assert.equal(takeIntent(new URLSearchParams(signedIn)), null);
  }
  const checkout = at("/share-market/?buy=sdo_1&dailyUsd=60&start=next");
  assert.equal(takeIntent(checkout)?.action, "buy");
  assert.equal(takeIntent(checkout), null);
});

test("an offer-only notice opens the smallest available choice without requesting checkout", () => {
  const item = { id: "sdo_a", whole: false, minDailyUsd: 30, availableDailyUsd: 45 } as import("./model").Item;
  const link = at("/share-market/?offer=sdo_a");
  const target = marketTarget(link, [item]);
  assert.equal(target.linked, item);
  assert.equal(target.dailyUsd, 45);
  assert.equal(target.whole, false);
  assert.equal(marketTarget(link, []).gone, true);
  const whole = { ...item, whole: true, minDailyUsd: WHOLE, availableDailyUsd: WHOLE };
  assert.equal(marketTarget(link, [whole]).whole, true);
  assert.equal(marketTarget(link, [whole]).linked, whole);
  for (const action of ["buy", "trial"]) {
    link.set("intent", action);
    assert.equal(takeIntent(link), null);
  }
});
