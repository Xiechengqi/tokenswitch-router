import assert from "node:assert/strict";
import test from "node:test";
import type { ClientSellerSummary } from "@/lib/client-seller-summary";
import { sellerStartState } from "./seller-start-state";

const user = { id: "seller", email: "seller+linux@example.test" };
const session = { authenticated: true, user };
const empty: ClientSellerSummary = {
  ownedClients: 0, onlineClients: 0, clients: [], pendingClients: [], shareCount: 0, hasTokenListings: false,
  listed: 0, rented: 0, history: 0, canSell: false,
};
const offline = { ...empty, ownedClients: 1, canSell: true };
const online = { ...offline, onlineClients: 1, clients: [{ id: "mine", name: "host", url: "https://host.example.test" }] };
const pendingClients = [{ name: "new", url: "https://new.example.test", createdAt: 1798358400000 }];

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
