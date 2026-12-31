import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "@/lib/i18n-all";
import { interpolate, type AppLocale, type MessageKey, type MessageValues } from "@/lib/i18n";
import type { ClientLeaseChange } from "@/lib/client-lease-change";
import { rentalAccountState } from "@/lib/client-checkout";
import { clearRentalQuery, filterReachableClients, requestRentalLogin, ROUTER_OPEN_LOGIN_EVENT } from "./host-utils";
import {clientMarketWorkspaceFromQuery,clientMarketTenantFromQuery,onlineShopSpecLine,
  onlineListingAvailability,onlineListingBuyerAction,onlineListingDirectlyRentable,onlineListingApprovable,onlineListingApprovalPending,onlineListingCatalogVisible,onlineListingInStock,onlineListingRentable,onlineStatusKey,preferredListingClient,
  aggregateOnlineShopCountries,shopContinentForCountry,SHOP_CONTINENTS,shopReliability,sellerStatusKey,
  sortShopListings,matchesShopQuery,endReasonKey,endReasonText,leaseChangeText} from "./host-utils";

test("only confirmed blocks target the selected plan's service filter", () => {
  const blocked = { state: "blocked", checkedAt: 10 } as const;
  const unknown = { state: "unknown", checkedAt: null } as const;
  const order = { inCatalog: true, ack: true, selfRental: false };
  for (const account of ["claude", "openai"] as const) {
    const other = account === "claude" ? "openai" : "claude";
    const state = rentalAccountState({ ...order, account, reach: { [account]: blocked } });
    assert.equal(state.blocked?.key, account);
    assert.deepEqual(state.blockedServices, []);
    assert.equal(state.canConfirm, true);
    const query = new URLSearchParams("rent=1&focus=host&country=JP");
    filterReachableClients(query, state.blocked!.key);
    assert.equal(query.get(account), "1");
    assert.equal(query.get("country"), "JP");
    assert.equal(query.get("scope"), "all");
    for (const key of [other, "focus", "rent"]) assert.equal(query.has(key), false);
    for (const reach of [undefined, {}, { [account]: unknown, [other]: blocked }, { [account]: { state: "blocked" } }]) {
      assert.equal(rentalAccountState({ ...order, account, reach }).blocked, undefined);
    }
  }
  for (const account of [null, "none", "other"] as const) {
    const state = rentalAccountState({ ...order, account, reach: { claude: blocked, openai: blocked } });
    assert.equal(state.blocked, undefined);
    assert.deepEqual(state.blockedServices, ["Claude", "OpenAI"]);
  }
});

test("the guest rental link is written on this login only, consumed once, and never left after cancel", () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "window");
  const events = new EventTarget();
  const params = new URLSearchParams("country=JP");
  let opens = 0;
  events.addEventListener(ROUTER_OPEN_LOGIN_EVENT, () => { opens++; });
  const dialog = (open: boolean) => events.dispatchEvent(new CustomEvent("router-login-dialog-changed", { detail: { open } }));
  const login = () => events.dispatchEvent(new CustomEvent("router-auth-changed", { detail: { accessToken: "signed-in" } }));
  try {
    Object.defineProperty(globalThis, "window", { configurable: true, value: events });
    requestRentalLogin("cancelled", change => change(params));
    dialog(true);
    dialog(false);
    login();
    assert.equal(params.toString(), "country=JP");

    const id = "host/2&scope=mine";
    requestRentalLogin(id, change => change(params));
    dialog(true);
    events.dispatchEvent(new CustomEvent("router-auth-changed", { detail: {} }));
    assert.equal(params.has("rent"), false);
    login();
    dialog(false);
    assert.equal(opens, 2);
    assert.equal(new URLSearchParams(params.toString()).get("focus"), id);
    assert.equal(params.get("rent"), "1");
    assert.equal(params.get("scope"), "all");
    clearRentalQuery(params);
    login();
    assert.equal(params.toString(), "country=JP&scope=all");
  } finally {
    if (original) Object.defineProperty(globalThis, "window", original);
    else Reflect.deleteProperty(globalThis, "window");
  }
});

test("seller and rental links select their workspace", () => {
  assert.equal(clientMarketWorkspaceFromQuery("selling", null), "selling");
  assert.equal(clientMarketWorkspaceFromQuery(null, "mine"), "selling");
  assert.equal(clientMarketWorkspaceFromQuery("rentals", null), "catalog");
  assert.equal(clientMarketWorkspaceFromQuery(null, null), "catalog");
  assert.equal(clientMarketWorkspaceFromQuery("manage", null), "manage");
  assert.equal(clientMarketWorkspaceFromQuery("audit", null), "manage"); // Links from before the audit moved.
  assert.equal(clientMarketTenantFromQuery("rentals", null), true);
  assert.equal(clientMarketTenantFromQuery(null, "rental-1"), true);
  assert.equal(clientMarketTenantFromQuery("selling", null), false);
});

test("online shop spec line uses GiB memory and leaves disk off the card", () => {
  assert.equal(onlineShopSpecLine(undefined), "");
  assert.equal(onlineShopSpecLine({ arch: "x86_64", cpu: 4, memoryBytes: 3.8 * 2 ** 30 }), "x86_64 · 4C · 3.8G");
  assert.equal(onlineShopSpecLine({ arch: "aarch64", cpu: null, memoryBytes: null }), "aarch64");
});

test("online shop cards count rentable listings and ignore occupied or offline ones", () => {
  assert.equal(onlineListingRentable({ state: "listed", exclusiveManagement: true, occupied: false, healthy: true }), true);
  assert.equal(onlineListingRentable({ state: "listed", exclusiveManagement: true, occupied: true, healthy: true }), false);
  assert.equal(onlineListingRentable({ state: "listed", exclusiveManagement: true, occupied: false, healthy: false }), false);
  assert.equal(onlineListingRentable({ state: "listed", occupied: false, healthy: true }), false);
  const cards = aggregateOnlineShopCountries([
    { country: "jp", state: "listed", exclusiveManagement: true, occupied: false, healthy: true },
    { country: "JP", state: "listed", exclusiveManagement: true, occupied: false, healthy: true },
    { country: "JP", state: "listed", exclusiveManagement: true, occupied: true, healthy: true },
    { country: null, state: "listed", exclusiveManagement: true, occupied: false, healthy: true },
  ]);
  const japan = cards.find((card) => card.code === "JP");
  assert.equal(japan?.idle, 2);
  assert.equal(japan?.total, 3);
  assert.equal(cards.find((card) => card.code === "unknown")?.continent, "other");
});

test("region availability uses the signed-in buyer's terms", () => {
  const listing = { country: "US", state: "listed", exclusiveManagement: true, occupied: false, healthy: true };
  const [buyer] = aggregateOnlineShopCountries([listing]);
  const [owner] = aggregateOnlineShopCountries([{ ...listing, owned: true, ownerRental: true }]);
  const [legacy] = aggregateOnlineShopCountries([{ ...listing, owned: true }]);
  const [gated] = aggregateOnlineShopCountries([{ ...listing, buyerAction: "request_access" }]);
  const [pending] = aggregateOnlineShopCountries([{ ...listing, buyerAction: "request_access" as const, buyerBlockReason: "approval_pending" as const }]);
  assert.equal(buyer.idle, 1);
  assert.equal(owner.idle, 1);
  assert.equal(legacy.total, 1);
  assert.equal(legacy.idle, 0);
  assert.equal(gated.idle, 1);
  assert.equal(pending.total, 1);
  assert.equal(pending.idle, 0);
});

test("Share usage is distinct from a Client rental for sellers only", () => {
  const seller = sellerStatusKey("share_in_use");
  assert.equal(sellerStatusKey("share_in_use", { paused: true, hostSyncPending: true }), seller);
  assert.equal(messages["zh-CN"][seller], "Share 有买家在用");
  assert.equal(messages.en[seller], "Share buyers are using it");
  const buyer = onlineStatusKey("share_in_use");
  assert.equal(messages["zh-CN"][buyer], "已出租");
  assert.equal(messages.en[buyer], "Rented");
  assert.equal(sellerStatusKey("occupied"), "online.occupied");
  assert.equal(sellerStatusKey("available", { paused: true }), "online.paused");
  assert.equal(sellerStatusKey("available", { hostSyncPending: true }), "online.hostSyncPending");
});

test("cards use the shared availability reason and apply self-rental eligibility separately", () => {
  const listing = { state: "listed", occupied: false, healthy: false, exclusiveManagement: true };
  assert.equal(onlineListingAvailability(listing), "unavailable");
  for (const availability of ["upgrading", "switching", "offline", "unavailable", "occupied", "share_in_use"] as const) {
    assert.equal(onlineListingAvailability({ ...listing, availability }), availability);
  }
  assert.equal(onlineListingAvailability({ ...listing, availability: "future_state" as never }), "unavailable");
  assert.equal(onlineListingRentable({ ...listing, availability: "share_in_use" as const }), false);
  assert.equal(onlineListingRentable({ ...listing, availability: "future_state" as never }), false);
  assert.equal(onlineStatusKey("share_in_use"), "online.occupied");
  assert.equal(onlineStatusKey("future_state"), "online.unknown");
  assert.equal(onlineListingAvailability({ ...listing, availability: "available", owned: true }), "upgrade_required");
  const available = { ...listing, availability: "available" as const };
  const gated = { ...available, buyerAction: "request_access" as const };
  assert.equal(onlineListingBuyerAction(gated, true), "request_access");
  assert.equal(onlineListingDirectlyRentable(gated), false);
  assert.equal(onlineListingApprovable(gated), true);
  assert.equal(onlineListingInStock(gated), true);
  assert.equal(onlineListingApprovable({ ...gated, buyerBlockReason: "approval_pending" as const }), false);
  assert.equal(onlineListingApprovalPending({ ...gated, buyerBlockReason: "approval_pending" as const }), true);
  assert.equal(onlineListingInStock({ ...gated, buyerBlockReason: "approval_pending" as const }), false);
  assert.equal(onlineListingCatalogVisible({ ...gated, buyerBlockReason: "approval_pending" as const }), true);
  assert.equal(onlineListingInStock({ ...gated, buyerBlockReason: "access_denied" as const }), false);
  assert.equal(onlineListingCatalogVisible({ ...gated, buyerBlockReason: "access_denied" as const }), false);
  assert.equal(onlineListingBuyerAction(available, false), "login");
  assert.equal(onlineListingDirectlyRentable({ ...available, buyerAction: "login" }), true);
  assert.equal(onlineListingBuyerAction({ ...available, owned: true, ownerRental: true }, true), "self_rent");
  assert.equal(onlineListingDirectlyRentable({ ...available, buyerAction: "unavailable" }), false);
});


test("the listing picker prefers a Client without Share buyers", () => {
  const client = (id: string, shareBuyers: number, listed = false) => ({
    installation: {
      id,
      platform: "linux",
      appVersion: "1",
      createdAt: "2026-01-01T00:00:00Z",
      lastSeenAt: "2026-01-01T00:00:00Z",
      marketLeaseV1: true,
      marketListed: listed,
      shareBuyers,
    },
    clientTunnel: { ownerEmail: "seller@example.test", subdomain: id, tunnelUrl: "", enabled: true, online: true, routeState: "connected" },
  }) as never;
  const busyFirst = [client("busy", 3), client("free", 0)];
  assert.equal(preferredListingClient(busyFirst)?.installation.id, "free");
  assert.equal(preferredListingClient([client("busy", 3), client("also-busy", 1)])?.installation.id, "busy");
  assert.equal(preferredListingClient([client("listed", 0, true), client("free", 0)])?.installation.id, "free");
});

test("shop continents keep ISO regions distinct and group unknown codes as other", () => {
  assert.equal(shopContinentForCountry("HK"), "asia");
  assert.equal(shopContinentForCountry("MO"), "asia");
  assert.equal(shopContinentForCountry("TW"), "asia");
  assert.equal(shopContinentForCountry("CN"), "asia");
  assert.equal(shopContinentForCountry("au"), "oceania");
  assert.equal(shopContinentForCountry("US"), "north_america");
  assert.equal(shopContinentForCountry("BR"), "south_america");
  assert.equal(shopContinentForCountry("DE"), "europe");
  assert.equal(shopContinentForCountry("ZA"), "africa");
  assert.equal(shopContinentForCountry("AQ"), "other");
  assert.equal(shopContinentForCountry(""), "other");
  assert.equal(shopContinentForCountry("CHN"), "other");
  assert.equal(SHOP_CONTINENTS[0], "all");
});

test("stable Clients with enough observations lead the catalog, with explicit price and age sorts", () => {
  const now = Date.parse("2026-06-29T12:00:00Z");
  const base = { owned: false, ownerRental: true, exclusiveManagement: true, healthy: true, occupied: false, state: "listed", cyclePriceMinor: 1200 };
  const covered = { observedMinutes30d: 24_000, observedDays30d: 28 };
  const rows = [
    { ...base, ...covered, installationId: "young", registeredAt: "2026-06-01T00:00:00Z", onlineRate30d: 99 },
    { ...base, installationId: "busy", registeredAt: "2025-01-01T00:00:00Z", availability: "occupied" as const, occupied: true },
    { ...base, ...covered, installationId: "old-low", registeredAt: "2026-01-01T00:00:00Z", onlineRate30d: 80, cyclePriceMinor: 500 },
    { ...base, ...covered, installationId: "old-high", registeredAt: "2026-01-01T00:00:00Z", onlineRate30d: 95 },
    { ...base, ...covered, installationId: "approval", registeredAt: "2026-01-01T00:00:00Z", onlineRate30d: 99, buyerAction: "request_access" as const },
    { ...base, ...covered, installationId: "pending", registeredAt: "2026-01-01T00:00:00Z", onlineRate30d: 100, buyerAction: "request_access" as const, buyerBlockReason: "approval_pending" as const },
    { ...base, installationId: "thin", registeredAt: "2025-06-01T00:00:00Z", onlineRate30d: 100, observedDays30d: 3, observedMinutes30d: 3 },
  ];
  assert.equal(shopReliability(rows.find((row) => row.installationId === "thin")!, now).sufficient, false);
  assert.deepEqual(sortShopListings(rows, "stability", now).map((row) => row.installationId), ["young", "old-high", "old-low", "thin", "approval", "pending", "busy"]);
  assert.equal(sortShopListings(rows, "price", now)[0]?.installationId, "old-low");
  assert.equal(sortShopListings(rows, "age", now)[0]?.installationId, "thin");

  // Sellers who often take Clients back go last among equals, in this order only.
  const marked = rows.map((row) => ({ ...row, rentalRecord: { frequentReclaims: ["young", "approval"].includes(row.installationId) } }));
  const order = (from: typeof rows, sort: "stability" | "price" | "age") => sortShopListings(from, sort, now).map((row) => row.installationId);
  assert.deepEqual(order(marked, "stability"), ["old-high", "old-low", "thin", "young", "approval", "pending", "busy"]);
  assert.deepEqual(order(marked, "price"), order(rows, "price"));
  assert.deepEqual(order(marked, "age"), order(rows, "age"));
});

test("shop search matches title, public name, seller and country, case-insensitively", () => {
  const listing = { title: "Tokyo Home", label: "client-8f3a21c0", sellerEmail: "seller@example.test", country: "JP" };
  const name = (code: string) => (code === "JP" ? "Japan" : code);
  for (const query of ["", "tokyo", "8F3A", "SELLER@", "jp", "japan"]) assert.equal(matchesShopQuery(listing, query, name), true, query);
  assert.equal(matchesShopQuery(listing, "germany", name), false);
  assert.equal(matchesShopQuery({ ...listing, country: null }, "unknown", name), false);
});

test("rental end reasons include seller reclaim and completed trials", () => {
  assert.equal(endReasonKey("provider_reclaim"), "clientMarket.endReason.provider_reclaim");
  assert.equal(endReasonKey("trial_completed"), "clientMarket.endReason.trial_completed");
  assert.equal(endReasonKey("client_outage"), "clientMarket.endReason.client_outage");
  assert.equal(endReasonKey("voluntary"), "clientTermination.voluntary");
  assert.equal(endReasonKey("something_new"), "clientTermination.systemExit");
  assert.equal(endReasonKey(null), "clientTermination.systemExit");
});

test("Client exit copy distinguishes rechecks, services, simultaneous changes and downtime in both languages", () => {
  const country = { from: "JP", to: "SG", pending: false };
  const moved: ClientLeaseChange = { country, services: [] };
  const pending = { ...moved, country: { ...country, pending: true } };
  const both: ClientLeaseChange = { country, services: ["Claude", "OpenAI"] };
  for (const locale of ["zh-CN", "en"] as AppLocale[]) {
    const zh = locale === "zh-CN";
    const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
    const buyer = (change: ClientLeaseChange) => leaseChangeText(change, locale, t, "buyer");
    assert.equal(buyer(moved), t("clientMarket.change.country", { from: zh ? "日本" : "Japan", to: zh ? "新加坡" : "Singapore" })
      + (zh ? "" : " ") + t("clientMarket.change.free"));
    assert.ok(buyer(pending).endsWith(t("clientMarket.change.pending")));
    for (const service of both.services) {
      const one = buyer({ country: null, services: [service] });
      assert.ok(one.includes(service) && one.includes("48") && one.endsWith(t("clientMarket.change.free")));
      assert.ok(!one.includes(service === "Claude" ? "OpenAI" : "Claude"));
    }
    const names = zh ? "Claude 和 OpenAI" : "Claude and OpenAI";
    assert.ok(buyer({ ...both, country: null }).includes(names));
    const seller = leaseChangeText(both, locale, t, "seller");
    assert.ok(seller.includes(zh ? "换回日本并恢复" : "switch back to Japan and restore") && seller.includes(names));
    const preview = leaseChangeText(both, locale, t, "preview", true);
    for (const part of [zh ? "新加坡" : "Singapore", names, t("clientMarket.change.outage")]) {
      assert.ok(preview.includes(part) && endReasonText("client_outage", both, locale, t).includes(part));
    }
    assert.equal(preview.split(t("clientMarket.change.preview")).length, 2);
    assert.doesNotMatch(preview, /。\s/);
    assert.doesNotMatch(leaseChangeText(pending, locale, t, "buyer", true), /确认后|If confirmed/);
    assert.equal(endReasonText("client_ai_blocked", null, locale, t), t("clientMarket.endReason.client_ai_blocked"));
    assert.equal(endReasonText("client_country_changed", undefined, locale, t), t("clientMarket.endReason.client_country_changed"));
  }
});

test("idle and unused releases have distinct labels", () => {
  assert.equal(endReasonKey("idle"), "clientMarket.endReason.idle");
  assert.equal(endReasonKey("unused"), "clientMarket.endReason.unused");
  assert.equal(endReasonKey("provider_reclaim"), "clientMarket.endReason.provider_reclaim");
});
