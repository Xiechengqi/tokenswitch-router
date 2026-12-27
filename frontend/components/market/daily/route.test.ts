import assert from "node:assert/strict";
import test from "node:test";
import { shareDailyHref, shareMarketHref, shareMarketTenantHref } from "@/lib/dashboard-nav";
import { buyDeepLinkOf, isSeatLink, viewOf } from "./route";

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
