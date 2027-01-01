import assert from "node:assert/strict";
import test from "node:test";
import type { ClientSellerSummary } from "@/lib/client-seller-summary";
import type { OnlineListing } from "@/lib/online-client-market";
import { sellerRentalHint, sellerRentalStock, sellerStartState } from "./seller-start-state";

const user = { id: "seller", email: "seller+linux@example.test" };
const session = { authenticated: true, user };
const empty: ClientSellerSummary = {
  ownedClients: 0, onlineClients: 0, clients: [], pendingClients: [], shareCount: 0, hasTokenListings: false,
  listed: 0, rented: 0, history: 0, canSell: false,
};
const offline = { ...empty, ownedClients: 1, canSell: true };
const online = { ...offline, onlineClients: 1, clients: [{ id: "mine", name: "host", url: "https://host.example.test" }] };
const pendingClients = [{ name: "new", url: "https://new.example.test", createdAt: 1798358400000 }];

test("install hints follow the market, current buyer and pending claims", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  const direct = { state: "listed", availability: "available", owned: false, buyerAction: "rent", cyclePriceMinor: 0 } as OnlineListing;
  const stock = sellerRentalStock([
    direct, { ...direct, accessPolicy: "approval", cyclePriceMinor: 100 },
    { ...direct, owned: true, ownerRental: true, buyerAction: "self_rent" },
    { ...direct, availability: "occupied" }, { ...direct, buyerAction: "request_access" },
    { ...direct, buyerBlockReason: "free_allowance_exhausted" },
  ]);
  assert.deepEqual(stock, { available: 2, free: 1 });
  const guest = { ...direct, buyerAction: "login" as const };
  assert.deepEqual(sellerRentalStock([guest, { ...guest, accessPolicy: "approval" }]), { available: 1, free: 1 });
  for (const market of ["token", "share", "client"] as const) {
    for (const viewer of [session, { authenticated: false }]) {
      assert.equal(sellerStartState(market, viewer, empty).start?.showRentalHint, market !== "client");
    }
    for (const summary of [offline, online, { ...empty, pendingClients }]) {
      assert.equal(sellerStartState(market, session, summary).start?.showRentalHint, false);
    }
  }
  for (const counts of [stock, undefined]) {
    assert.equal(sellerRentalHint("client", zh, true, counts), null);
    assert.equal(sellerRentalHint("share", zh, false, counts), null);
    assert.deepEqual(sellerRentalHint("share", en, true, counts), {
      href: "/token-market/?view=selling",
      text: "No Linux server? You can rent a Client and sell by usage on the Token Market.",
    });
  }
  assert.deepEqual(sellerRentalHint("token", zh, true, stock), {
    href: "/client-market/?view=catalog&rentable=1",
    text: "没有 Linux 服务器？租一台 Client 放你的账号，也能卖。现在有 2 台可租，1 台免费。",
  });
  assert.equal(sellerRentalHint("token", en, true, { available: 2, free: 0 })?.text,
    "No Linux server? Rent a Client for your account and sell from it. 2 available now.");
  assert.equal(sellerRentalHint("token", en, true)?.text, "No Linux server? Rent a Client for your account and sell from it.");
  assert.equal(sellerRentalHint("token", zh, true, sellerRentalStock([])), null);
});

test("only Token sellers can start with a rented workspace", () => {
  const rental = { id: "lease", name: "rent-one", url: "https://rent-one.example.test" };
  const status = { ...empty, rentedClients: [rental] };
  const token = sellerStartState("token", session, status).start;
  assert.equal(token?.current, 1);
  assert.equal(token?.command, undefined);
  assert.equal(token?.showRentalHint, false);
  assert.deepEqual(token?.clients, [{ ...rental, tenant: true }]);
  assert.equal(sellerStartState("token", session, { ...status, ownedClients: 1 }).start?.offline, false);
  assert.deepEqual(sellerStartState("token", { authenticated: false }, status).start?.clients, []);
  for (const market of ["share", "client"] as const)
    assert.deepEqual(sellerStartState(market, session, status), sellerStartState(market, session, empty));
});

test("guests see the first step without a command, even with a stale email", () => {
  for (const market of ["share", "token", "client"] as const) {
    const { start } = sellerStartState(market, { authenticated: false, user }, { ...empty, pendingClients });
    assert.equal(start?.current, 0);
    assert.equal(start?.command, undefined);
    assert.deepEqual(start?.pendingClients, []);
    assert.equal(sellerStartState(market, session, undefined).start, null);
    assert.equal(sellerStartState(market, { authenticated: true }, empty).start?.command, undefined);
  }
});

test("pending sign-in comes before installation or offline help until an owned Client is online", () => {
  for (const market of ["share", "token", "client"] as const) {
    for (const previous of [empty, offline]) {
      const { start } = sellerStartState(market, session, { ...previous, pendingClients });
      assert.equal(start?.current, 0);
      assert.equal(start?.offline, false);
      assert.deepEqual(start?.pendingClients, pendingClients);
      assert.ok(start?.command?.endsWith("'" + user.email + "'"));
    }
    const { start } = sellerStartState(market, session, { ...online, pendingClients });
    assert.equal(start?.current, 1);
    assert.deepEqual(start?.pendingClients, []);
    assert.equal(start?.command, undefined);
  }
});

test("Share and Token progress follows installation, live connections and Share creation", () => {
  for (const market of ["share", "token"] as const) {
    const install = sellerStartState(market, session, empty).start;
    assert.deepEqual(install?.steps, ["install", "share", "price"]);
    assert.equal(install?.current, 0);
    assert.ok(install?.command?.endsWith("'" + user.email + "'"));
    const stopped = sellerStartState(market, session, offline).start;
    assert.equal(stopped?.offline, true);
    assert.equal(stopped?.current, 0);
    assert.equal(stopped?.command, undefined);
    const create = sellerStartState(market, session, online).start;
    assert.equal(create?.current, 1);
    assert.deepEqual(create?.clients, online.clients);
    assert.equal(create?.command, undefined);
    assert.equal(sellerStartState(market, session, { ...online, shareCount: 1 }).start, null);
    // Inventory can get ahead of the summary, even when every Share is blocked.
    assert.equal(sellerStartState(market, session, empty, { hasShares: true }).start, null);
  }
});

test("listed or returning sellers keep their workspace, including past Token sales", () => {
  for (const market of ["share", "token", "client"] as const) {
    for (const activity of [{ hasListings: true }, { hasEarnings: true }])
      assert.deepEqual(sellerStartState(market, session, empty, activity), { start: null, hasSales: true });
  }
  assert.equal(sellerStartState("token", session, empty).hasSales, false);
  assert.equal(sellerStartState("token", session, { ...empty, hasTokenListings: true }).start, null);
});

test("Client has two steps and can be priced without a Share", () => {
  assert.deepEqual(sellerStartState("client", session, empty).start?.steps, ["install", "price"]);
  assert.equal(sellerStartState("client", session, offline).start?.offline, true);
  const start = sellerStartState("client", session, online).start;
  assert.equal(start && start.steps[start.current], "price");
  for (const counts of [{ listed: 1 }, { rented: 1 }, { history: 1 }])
    assert.equal(sellerStartState("client", session, { ...empty, ...counts }).start, null);
});
