import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { clientRentalLabel, parseClientRentalPage, parseClientRentalDetail, type ClientRentalRecord, type ClientRentalDetail } from "./client-rentals";
import { clientRentalsMessagesEn, clientRentalsMessagesZh } from "./client-rentals-messages";
import { formatWalletUnits } from "./market-wallet-money";

const at = "2026-01-01T00:00:00Z";
function record(): ClientRentalRecord {
  return { id: "job:original", installationId: "old-client", providerEmail: "provider@example.test", clientSubdomain: "original-name", countryCode: null,
    provenance: "historical_record", createdAt: at, activatedAt: at, endedAt: at, cleanupConfirmedAt: null,
    contractId: "contract", status: "ended", cleanupStatus: "pending", attention: "cleanup_pending", terminationId: "termination",
    pricingModel: "prepaid_calendar_month", cyclePriceMinor: 5, dailyRateMinor: null, offerRevision: 1, trialSecondsRemaining: 0,
    renewalPolicy: "manual", group: "history", periodEnd: at, expiresAt: null, freeDurationDays: null, contractStatus: "ending",
    money: { chargedUnits: "432000", returnedUnits: "345600", serviceUnits: "43200", compensationUnits: "43200", unfulfilledUnits: "0", refundedUnits: "21600", netUnits: "64800" } };
}
const page = () => ({ items: [record()], view: "history", total: 1, page: 1, totalPages: 1, pageSize: 5, focusedId: null, serverNow: at });
const detail = (): ClientRentalDetail => ({ record: record(), rental: null, periods: [], periodsNextCursor: null, events: [], eventsNextCursor: null, trialConsumedSeconds: 30, serverNow: at, settlement: null });
const source = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("current rental index checks identity and status separately from paginated history", () => {
  const row = { id: "lease:1", installationId: "1", clientSubdomain: null, status: "opening", attention: "none" };
  assert.deepEqual(parseClientRentalPage({ ...page(), currentIndex: [row] }, "history").currentIndex, [row]);
  for (const patch of [{ status: "invalid" }, { attention: "other" }, { id: "" }]) {
    assert.throws(() => parseClientRentalPage({ ...page(), currentIndex: [{ ...row, ...patch }] }, "history"));
  }
});
test("personal history keeps exact wallet amounts and stopped-but-unsettled services", () => {
  const value = parseClientRentalPage(page(), "history");
  assert.equal(value.items[0].attention, "cleanup_pending");
  assert.equal(formatWalletUnits(value.items[0].money!.netUnits), "$0.0075");
  assert.equal(formatWalletUnits(value.items[0].money!.compensationUnits), "$0.005");
  assert.equal(parseClientRentalDetail(detail(), record().id).rental, null);
  assert.equal(clientRentalLabel({ ...record(), clientSubdomain: null }), "old-client");
  assert.equal(parseClientRentalPage({ ...page(), items: [{ ...record(), money: null }] }, "history").items[0].money, null);
});
test("personal pagination rejects wrong actors' shapes, duplicate records and guessed groups", () => {
  for (const patch of [{ view: "current" }, { page: 0 }, { page: 2 }, { pageSize: 50 }, { total: 2 }, { totalPages: 2 }, { focusedId: "not-on-page" }, { items: [record(), record()], total: 2 }, { items: [{ ...record(), group: "current" }] }, { items: [{ ...record(), status: "paid" }] }]) {
    assert.throws(() => parseClientRentalPage({ ...page(), ...patch }, "history"));
  }
  const five = Array.from({ length: 5 }, (_, n) => ({ ...record(), id: `rental-${n}` }));
  assert.equal(parseClientRentalPage({ ...page(), items: five, total: 23, page: 3, totalPages: 5 }, "history").page, 3);
  assert.equal(parseClientRentalPage({ ...page(), items: five.slice(0, 3), total: 23, page: 5, totalPages: 5 }, "history").items.length, 3);
  assert.equal(parseClientRentalPage({ ...page(), items: [], total: 0 }, "history").total, 0);
});
test("personal money is integer evidence, never recomputed prices or duplicated compensation", () => {
  for (const amount of ["1e3", "-1", "1.5", "01", "9223372036854775808", 432000, null]) {
    assert.throws(() => parseClientRentalPage({ ...page(), items: [{ ...record(), money: { ...record().money, chargedUnits: amount } }] }, "history"));
  }
  assert.throws(() => parseClientRentalPage({ ...page(), items: [{ ...record(), money: { ...record().money, netUnits: "129600" } }] }, "history"));
});
test("history cannot acquire live actions and detail pagination stays inside the record", () => {
  assert.throws(() => parseClientRentalDetail({ ...detail(), rental: { installationId: "old-client", isClientOwner: true } }, record().id));
  assert.throws(() => parseClientRentalDetail(detail(), "someone-else"));
  assert.throws(() => parseClientRentalDetail({ ...detail(), periodsNextCursor: 1 }, record().id));
  assert.throws(() => parseClientRentalDetail({ ...detail(), eventsNextCursor: "foreign" }, record().id));
  const current = { ...record(), group: "current", status: "trialing", endedAt: null };
  assert.throws(() => parseClientRentalDetail({ ...detail(), record: current, rental: { installationId: "another-client", isClientOwner: true } }, record().id));
});
test("current rental actions require a valid matching live lifecycle", () => {
  const current = { ...record(), group: "current", status: "trialing", endedAt: null };
  const rental = { leaseId: current.installationId, contractId: current.contractId, canDispute: false, openDispute: false };
  assert.ok(parseClientRentalDetail({ ...detail(), record: current, rental }, record().id).rental);
  const aiReach = { claude: { state: "blocked", checkedAt: 1_790_000_000 }, openai: { state: "unknown", checkedAt: null } };
  assert.deepEqual(parseClientRentalDetail({ ...detail(), record: current, rental: { ...rental, aiReach } }, record().id).rental?.aiReach, aiReach);
  const outage = { startedAt: 1790000000, continuousSeconds: 10800, weekSeconds: 172800, exitFree: true, waitSeconds: 0 };
  const offline = { ...rental, outage, outageUnchargedSeconds: 7200 };
  assert.deepEqual(parseClientRentalDetail({ ...detail(), record: current, rental: offline }, record().id).rental, offline);
  for (const patch of [{ outage: { ...outage, weekSeconds: -1 } }, { outageUnchargedSeconds: "1" }, { leaseId: "another-lease" }, { contractId: "foreign-contract" }, { openDispute: "true" }, { canDispute: null }]) {
    assert.throws(() => parseClientRentalDetail({ ...detail(), record: current, rental: { ...rental, ...patch } }, record().id));
  }
});
test("a reclaim's compensation may be missing but never malformed", () => {
  const current = { ...record(), group: "current", status: "paid", endedAt: null };
  const live = (reclaimCompensation: unknown) => parseClientRentalDetail({ ...detail(), record: current, rental: {
    leaseId: current.installationId, contractId: current.contractId, canDispute: false, openDispute: false, reclaimCompensation,
  } }, current.id).rental?.reclaimCompensation;
  const saved = (reclaimCompensation: unknown) => parseClientRentalDetail({ ...detail(), settlement: {
    reason: "provider_reclaim", heldUnits: "0", returnedUnits: "100", compensationUnits: "0",
    responsibility: "provider", cutoffAt: at, cleanupConfirmedAt: null, claim: "note", reclaimCompensation,
  } }, current.id).settlement?.reclaimCompensation;
  const estimate = { rateBps: 1000, capUnits: "86400000", payableUnits: "0" };
  const paid = { state: "paid", capUnits: "86400000", paidUnits: "86400000", contestUntil: null, settledAt: at };
  for (const value of [undefined, null]) {
    assert.equal(live(value), value);
    assert.equal(saved(value), value);
  }
  assert.deepEqual(live(estimate), estimate);
  assert.deepEqual(saved(paid), paid);
  assert.throws(() => live({ ...estimate, payableUnits: 5 }));
  assert.throws(() => saved({ ...paid, paidUnits: null }));
});
test("live changes may be pending but settlement only accepts confirmed countries and known services", () => {
  const current = { ...record(), group: "current", status: "paid", endedAt: null };
  const live = (change: unknown) => parseClientRentalDetail({ ...detail(), record: current, rental: {
    leaseId: current.installationId, contractId: current.contractId, canDispute: false, openDispute: false, change,
  } }, current.id).rental?.change;
  const saved = (changeWaiver: unknown) => parseClientRentalDetail({ ...detail(), settlement: {
    reason: "client_country_changed", heldUnits: "0", returnedUnits: "100", compensationUnits: "0",
    responsibility: "none", cutoffAt: at, cleanupConfirmedAt: null, changeWaiver,
  } }, current.id).settlement?.changeWaiver;
  const country = { from: "JP", to: "SG", pending: false };
  const change = { country, services: ["Claude", "OpenAI"] };
  const pending = { country: { ...country, pending: true }, services: [] };
  assert.deepEqual(live(pending), pending);
  assert.throws(() => saved(pending));
  for (const value of [undefined, null, change, { country: null, services: ["OpenAI"] }]) {
    assert.deepEqual(live(value), value);
    assert.deepEqual(saved(value), value);
  }
  for (const bad of [{ country: null, services: [] }, { ...change, services: ["Claude", "Claude"] },
    { ...change, services: ["unknown"] }, { country: { ...country, to: "JP" }, services: [] },
    { country: { ...country, from: "192.0.2.1" }, services: [] }]) {
    assert.throws(() => live(bad));
    assert.throws(() => saved(bad));
  }
});

test("buyer checkout reveals the rented workspace in the catalog and the market gates Owner audit before any read", () => {
  assert.doesNotMatch(source("components/dashboard/account-client-section.tsx"), /ClientRentalRecords/);
  const market = source("components/dashboard/client-market-page.tsx");
  assert.doesNotMatch(market, /<ClientRentalRecords/);
  assert.match(market, /router.replace\(clientMarketTenantHref\(rentalFocus\)\)/);
  const records = source("components/dashboard/client-market/rental-records.tsx");
  assert.doesNotMatch(records, /clientRentals\.refresh/);
  assert.doesNotMatch(records, /RefreshCw/);
  const shared = source("components/dashboard/client-market/rental-records.tsx");
  assert.match(source("components/dashboard/client-market/online-market.tsx"), /<ClientRentalHistory/);
  assert.match(shared, /getClientRentals\("history"/);
  assert.doesNotMatch(shared, /getClientMarketHosts|localStorage|sessionStorage/);
  assert.match(shared, /document.visibilityState === "visible"/);
  assert.match(shared, /!expanded/);
  // The audit is an owner-only tab: it reads only while mounted, remounts per
  // account and aborts its reads when the owner leaves the tab.
  const audit = source("components/dashboard/client-market/rental-audit-panel.tsx");
  assert.match(audit, /if \(!session\?\.authenticated \|\| session\.canAuditClientMarket !== true \|\| !session\.user\) return undefined;/);
  assert.match(audit, /<ClientAudit key=\{actor\}/);
  const workspace = source("components/market/rental-audit-workspace.tsx");
  assert.match(workspace, /return \(\) => controller\.abort\(\);/);
  assert.doesNotMatch(workspace, /localStorage|sessionStorage/);
  assert.doesNotMatch(market, /<ClientRentalAuditPanel/);
  const online = source("components/dashboard/client-market/online-market.tsx");
  assert.match(online, /canAudit=\{!!actor && session\?\.canAuditClientMarket === true\}/);
  assert.match(online, /canManage \? \[\{ id: "manage" as const/);
  assert.match(online, /view === "manage" \? \([\s\S]*?<LazyRentalAuditPanel/);
  assert.match(online, /\n\s+\{ id: "selling", label: t\("market.tab.selling"\)/);
  assert.match(online, /next\.set\("scope", "mine"\)/);
  assert.match(online, /revision=\{auditRevision\}/);
  assert.match(source("components/dashboard/client-market/client-checkout.tsx"), /onReceipt\(leaseId,\s*state\)/);
  assert.match(source("components/dashboard/client-market/rental-detail.tsx"), /<LeaseActions/);
});
test("personal records have complete bilingual copy", () => {
  assert.deepEqual(Object.keys(clientRentalsMessagesEn).sort(), Object.keys(clientRentalsMessagesZh).sort());
  for (const text of [...Object.values(clientRentalsMessagesEn), ...Object.values(clientRentalsMessagesZh)]) assert.ok(text.trim());
});

test("idle notices and future reason codes leave the rental usable", () => {
  const current = { ...record(), group: "current", status: "paid", endedAt: null };
  for (const reason of ["idle", "need_machine", "tenant_violation", "other", "future"]) {
    const rental = { leaseId: current.installationId, contractId: current.contractId, canDispute: false, openDispute: false,
      reclaimMode: reason === "idle" ? "idle" : "notice", reclaimReason: reason, reclaimEffectiveAt: 123 };
    const parsed = parseClientRentalDetail({ ...detail(), record: current, rental }, current.id);
    assert.equal(parsed.rental?.reclaimReason, reason === "future" ? null : reason);
  }
});
