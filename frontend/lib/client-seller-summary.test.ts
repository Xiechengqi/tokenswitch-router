import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { parseClientSellerSummary } from "./client-seller-summary";

const summary = {
  ownedClients: 1, onlineClients: 1, clients: [{ id: "one", name: "host", url: "https://host.example.test" }],
  pendingClients: [{ name: "new", url: "https://new.example.test", createdAt: 1798358400000 }],
  shareCount: 0, hasTokenListings: false, listed: 0, rented: 0, history: 0, canSell: true,
};

test("seller summary accepts only whole counts and an explicit verdict", () => {
  assert.equal(parseClientSellerSummary(summary).canSell, true);
  for (const patch of [
    { ownedClients: -1 }, { listed: 1.5 }, { rented: "1" }, { history: null }, { canSell: "true" },
    { onlineClients: 2 }, { onlineClients: 0 }, { shareCount: -1 }, { hasTokenListings: 0 }, { clients: [{ id: "one" }] },
    { pendingClients: null }, { pendingClients: Array(4).fill(summary.pendingClients[0]) },
    { pendingClients: [{ ...summary.pendingClients[0], createdAt: "2026-12-27 00:00:00" }] },
    { pendingClients: [{ ...summary.pendingClients[0], url: "" }] },
  ]) {
    assert.throws(() => parseClientSellerSummary({ ...summary, ...patch }));
  }
  assert.throws(() => parseClientSellerSummary(null));
});

test("tenant consoles are optional on older Routers and independent of owned counts", () => {
  const rental = { id: "lease", name: "rent-one", url: "https://rent-one.example.test" };
  const none = { ...summary, ownedClients: 0, onlineClients: 0, clients: [], canSell: false };
  assert.equal(parseClientSellerSummary(none).rentedClients, undefined);
  assert.deepEqual(parseClientSellerSummary({ ...none, rentedClients: [rental] }).rentedClients, [rental]);
  for (const rentedClients of [null, Array(4).fill(rental), [{ ...rental, id: "" }], [{ ...rental, url: "invalid" }]])
    assert.throws(() => parseClientSellerSummary({ ...none, rentedClients }));
});

test("selling accepts a direct link for everyone and only management falls back to the catalog", () => {
  const online = readFileSync(new URL("../components/dashboard/client-market/online-market.tsx", import.meta.url), "utf8");
  assert.match(online, /const view = requested === "manage" && !canAudit \? "catalog" : requested/);
  assert.match(online, /const showInventory = view === "selling" && authenticated/);
});
