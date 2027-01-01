import assert from "node:assert/strict";
import test from "node:test";
import { existsSync, readFileSync } from "node:fs";
import {
  clientMarketHref,
  gatewayAddRouteHref,
  normalizeDashboardPath,
  pathnameForDashboardShell,
  shareMarketHref,
  shareCardUrl,
  shareLimitsHref,
  shareLimitsId,
  shareLimitsTarget,
  accountNavHrefFromPathname, isAccountNavHref, PROVIDER_ACCESS_HREF, PROVIDER_INCOME_HREF, providerCenterTab,
  ACCOUNT_MARKET_FILTERS, accountMarketFilter, accountUsageView, legacyAccountHref, notificationSettingsTab,
  clientMarketRegionHref, marketAlertHref, shareMarketShopHref, tokenMarketModelHref,
} from "./dashboard-nav";

test("Market Provider deep links use opaque query values without losing other scope", () => {
  const share = new URL(shareMarketHref({
    workspace: "rentals",
    shareId: "share/one",
    providerId: "mp_public/value",
  }), "https://router.test");
  assert.equal(share.pathname, "/share-market/");
  assert.equal(share.searchParams.get("view"), "rentals");
  assert.equal(share.searchParams.get("focus"), "share/one");
  assert.equal(share.searchParams.get("provider"), "mp_public/value");

  const client = new URL(
    clientMarketHref({ providerId: "mp_public/value" }),
    "https://router.test",
  );
  assert.equal(client.pathname, "/client-market/");
  assert.equal(client.searchParams.get("provider"), "mp_public/value");
  assert.equal(client.searchParams.has("country"), false);
  const country = new URL(clientMarketHref({ providerId: "mp_public/value", country: " de " }), client);
  assert.equal(country.searchParams.get("provider"), "mp_public/value");
  assert.equal(country.searchParams.get("country"), "DE");
  for (const unknown of ["—", "", "unknown"]) {
    assert.equal(new URL(clientMarketHref({ providerId: "mp_public/value", country: unknown }), client).href, client.href);
  }
});

test("Provider Rank is a first-class dashboard destination", () => {
  assert.equal(normalizeDashboardPath("/providers/"), "/providers/");
  assert.equal(pathnameForDashboardShell("/providers/?provider=mp_public"), "providers");
});

test("the gateway is its own dashboard destination with an add-rule deep link", () => {
  assert.equal(normalizeDashboardPath("/gateway/"), "/gateway/");
  assert.equal(pathnameForDashboardShell("/gateway/"), "gateway");
  const href = new URL(gatewayAddRouteHref("share/one"), "https://router.test");
  assert.equal(href.pathname, "/gateway/");
  assert.equal(href.searchParams.get("action"), "add-route");
  assert.equal(href.searchParams.get("shareId"), "share/one");
});

test("home entry settings stay inside the account security section", () => {
  assert.equal(normalizeDashboardPath("/account/home/"), "/account/security/");
  assert.equal(pathnameForDashboardShell("/account/home/"), "account");
  assert.equal(accountNavHrefFromPathname("/account/home/"), "/account/security/");
  assert.equal(isAccountNavHref("/account/home/"), false);
  assert.equal(isAccountNavHref("/account/security/"), true);
});

test("merged account sections keep every retired section highlighted and remembered", () => {
  for (const [old, current] of [
    ["/account/api-keys/", "/account/security/"],
    ["/account/consumer-usage/", "/account/usage/"],
    ["/account/provider-usage/", "/account/usage/"],

  ]) {
    assert.equal(accountNavHrefFromPathname(old), current, old);
  }
});

test("retired account addresses keep their role, market and focus", () => {
  assert.equal(accountNavHrefFromPathname("/account/rentals/"), null);
  assert.equal(existsSync(new URL("../app/(dashboard)/account/rentals/page.tsx", import.meta.url)), false);
  assert.equal(legacyAccountHref("/account/client/", "?tab=provider&focus=inst-1"),
    "/account/provider-settings/?tab=listings&market=client&focus=inst-1");
  assert.equal(legacyAccountHref("/account/client/", "?tab=user&focus=inst-1"), "/client-market/?view=catalog&scope=mine&recordId=inst-1");
  assert.equal(legacyAccountHref("/account/share", ""), "/share-market/?view=catalog&scope=mine");
  assert.equal(legacyAccountHref("/account/share/", "?tab=provider"), "/account/provider-settings/?tab=listings&market=share");
  assert.equal(legacyAccountHref("/account/api-keys/"), "/account/security/");
  assert.equal(legacyAccountHref("/account/home/"), "/account/security/");
  assert.equal(legacyAccountHref("/account/provider-usage/"), "/account/usage/?view=provider");
  assert.equal(legacyAccountHref("/account/consumer-usage/"), "/account/usage/?view=consumer");
  assert.equal(legacyAccountHref("/account/market-access/"), "/account/provider-settings/?tab=access");
  assert.equal(legacyAccountHref("/account/market-readiness/"), "/account/provider-settings/");
  assert.equal(legacyAccountHref("/account/wallet/"), null);
});

test("seller links keep daily Share focus separate from legacy seats", () => {
  assert.equal(shareMarketHref({ workspace: "selling" }), "/share-market/?view=selling");
  assert.equal(shareMarketHref({ workspace: "selling", shareId: "s/a+b" }), "/share-market/?view=selling&focus=s%2Fa%2Bb");
  assert.equal(shareMarketHref({ workspace: "selling", seats: true }), "/share-market/?legacy=1&view=selling");
  assert.equal(legacyAccountHref("/account/share/", "?tab=provider&focus=l%2F1"),
    "/account/provider-settings/?tab=listings&market=share&focus=l%2F1");
});

test("account view parameters fall back to a safe default", () => {
  assert.deepEqual(ACCOUNT_MARKET_FILTERS, ["all", "share", "token", "client"]);
  for (const market of ACCOUNT_MARKET_FILTERS) assert.equal(accountMarketFilter(market), market);
  assert.equal(accountMarketFilter(null), "all");
  assert.equal(accountMarketFilter("other"), "all");
  assert.equal(accountUsageView("provider"), "provider");
  assert.equal(accountUsageView(null), "consumer");
  assert.equal(notificationSettingsTab("history"), "history");
  assert.equal(notificationSettingsTab("bogus"), "channels");
});

test("platform balance has a permanent account destination", () => {
  assert.equal(normalizeDashboardPath("/account/wallet/"), "/account/wallet/");
  assert.equal(pathnameForDashboardShell("/account/wallet/"), "account");
});

test("funds, Provider settings and compatibility routes have distinct destinations", () => {
  assert.equal(normalizeDashboardPath("/account/earnings/"), null);
  assert.equal(normalizeDashboardPath("/account/provider-settings/"), "/account/provider-settings/");
  for (const old of ["market-readiness", "market-access"]) {
    assert.equal(normalizeDashboardPath(`/account/${old}/`), "/account/provider-settings/");
  }
  assert.equal(normalizeDashboardPath("/account/billing/"), null);
  assert.equal(normalizeDashboardPath("/account/payments/"), null);
});
test("Provider income has no retired route or navigation compatibility shim", () => {
  assert.equal(PROVIDER_INCOME_HREF, "/account/provider-settings/?tab=income");
  assert.equal(isAccountNavHref("/account/earnings/"), false);
  assert.equal(accountNavHrefFromPathname("/account/earnings/"), null);
  assert.equal(existsSync(new URL("../app/(dashboard)/account/earnings/page.tsx", import.meta.url)), false);
  assert.equal(existsSync(new URL("../components/dashboard/account-earnings-page.tsx", import.meta.url)), false);
  assert.doesNotMatch(readFileSync(new URL("../components/dashboard/account-shell.tsx", import.meta.url), "utf8"), /getMarketProviderFinance|account\.nav\.earnings|hasEarnings/);
});

test("Provider center tabs come from the query and still honor the old income anchor", () => {
  assert.equal(PROVIDER_ACCESS_HREF, "/account/provider-settings/?tab=access");
  assert.equal(providerCenterTab("access"), "access");
  assert.equal(providerCenterTab("contact", "#income"), "contact");
  assert.equal(providerCenterTab(null, "#income"), "income");
  assert.equal(providerCenterTab("listings"), "listings");
  // Without a tab the page opens at once on what the Provider rents out.
  assert.equal(providerCenterTab("unknown", ""), "listings");
  assert.equal(providerCenterTab(null), "listings");
});

test("only an unambiguous limits link can prompt for sign-in", () => {
  assert.equal(shareLimitsId("?limits=s%2Fa%2Bb"), "s/a+b");
  for (const search of ["", "?limits=", "?limits=demo&limits=demo", "?limits=demo&focusKind=share",
    "?limits=demo&drawerKind=client", "?limits=demo&action=connect", "?limits=demo&tab="]) {
    assert.equal(shareLimitsId(search), null, search);
  }
});

test("a limits link waits for the signed-in list and only opens settings for a manager", () => {
  const manager = { canManage: true };
  const shares = new Map([["s/a+b", manager], ["invited", { canManage: false }]]);
  const search = "?limits=s%2Fa%2Bb";
  assert.equal(shareLimitsTarget(search, null), null);
  assert.deepEqual(shareLimitsTarget(search, shares), { id: "s/a+b", edit: manager });
  assert.deepEqual(shareLimitsTarget("?limits=invited", shares), { id: "invited", edit: null });
  assert.deepEqual(shareLimitsTarget("?limits=missing", shares), { id: "missing", edit: null });
});

test("ordinary visits, existing focus links and the card left after consuming limits never open settings", () => {
  const shares = new Map([["demo", { canManage: true }]]);
  const card = new URL(shareCardUrl("https://router.test", "demo"));
  for (const search of ["", "?limits=", "?limits=demo&limits=other", card.search,
    card.search + "&limits=demo", "?focusKind=client&focusId=abc", "?action=connect&limits=demo"]) {
    assert.equal(shareLimitsTarget(search, shares), null);
  }
});

test("a shared card URL contains only the stable encoded Share focus on the Router home page", () => {
  const url = new URL(shareCardUrl("https://router.test:8080/share-market/?tab=mine&action=connect&rental=private#details", "share/a +?#&"));
  assert.equal(url.origin, "https://router.test:8080");
  assert.equal(url.pathname, "/");
  assert.equal(url.hash, "");
  assert.deepEqual([...url.searchParams], [["focusKind", "share"], ["focusId", "share/a +?#&"]]);
});

test("token model deep links open the catalog drawer", () => {
  assert.equal(tokenMarketModelHref("claude-sonnet-4"), "/token-market/?view=catalog&model=claude-sonnet-4");
  // Encoding is the form-url-encoded kind: what matters is what the shop reads back.
  const special = new URL(tokenMarketModelHref("claude x/y"), "https://router.test");
  assert.equal(special.searchParams.get("model"), "claude x/y");
  assert.equal(tokenMarketModelHref(), "/token-market/?view=catalog");
});

test("share shop deep links preselect quota, whole and provider", () => {
  assert.equal(shareMarketShopHref({ dailyUsd: 30, family: "anthropic" }), "/share-market/?view=shop&dailyUsd=30&family=anthropic");
  assert.equal(shareMarketShopHref({ whole: true }), "/share-market/?view=shop&whole=1");
  assert.equal(shareMarketShopHref({ whole: true, family: "openai" }), "/share-market/?view=shop&whole=1&family=openai");
  // A whole Share has no daily amount, even if one slipped in.
  assert.equal(shareMarketShopHref({ whole: true, dailyUsd: 30 }), "/share-market/?view=shop&whole=1");
  assert.equal(shareMarketShopHref(), "/share-market/?view=shop");
});

test("client region deep links prefer a country over a continent", () => {
  assert.equal(clientMarketRegionHref({ country: "US" }), "/client-market/?country=US");
  assert.equal(clientMarketRegionHref({ continent: "asia" }), "/client-market/?continent=asia");
  assert.equal(clientMarketRegionHref(), "/client-market/");
});

test("market alert hrefs dispatch per market and drop junk", () => {
  assert.equal(marketAlertHref("token", { model: "m" }), "/token-market/?view=catalog&model=m");
  assert.equal(marketAlertHref("token", {}), "/token-market/?view=catalog");
  assert.equal(marketAlertHref("share", { whole: false, dailyUsd: 30, provider: "anthropic" }), "/share-market/?view=shop&dailyUsd=30&family=anthropic");
  assert.equal(marketAlertHref("share", { whole: true }), "/share-market/?view=shop&whole=1");
  assert.equal(marketAlertHref("client", { country: "US", continent: "europe" }), "/client-market/?country=US");
  assert.equal(marketAlertHref("client", { continent: "asia" }), "/client-market/?continent=asia");
  assert.equal(marketAlertHref("voucher", { amountUsd: 33 }), "/vouchers/?view=shop");
  // Never reflect a payload URL: unknown markets and junk fields go home.
  assert.equal(marketAlertHref("mars", { link: "https://evil.example" }), "/");
  assert.equal(marketAlertHref("client", {}), "/client-market/");
});

test("usage and notifications open only the requested Share's limit editor", () => {
  const id = "a/b&c+?action=other";
  const url = new URL(shareLimitsHref(id), "https://router.test");
  assert.equal(url.pathname, "/");
  assert.deepEqual([...url.searchParams], [["limits", id]]);
  assert.equal(shareLimitsId(url.search), id);
});
