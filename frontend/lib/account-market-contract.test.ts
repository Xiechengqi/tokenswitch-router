import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { accountMarketMessagesEn, accountMarketMessagesZh } from "./account-market-messages";
import { walletPolicyMessagesEn, walletPolicyMessagesZh } from "./wallet-policy-messages";
import { walletMessagesZh } from "./wallet-messages";

const source = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("full and quick wallets share one guarded top-up implementation", () => {
  for (const path of ["components/dashboard/platform-wallet-panel.tsx", "components/market/wallet-quick-dialog.tsx"]) {
    const code = source(path);
    assert.match(code, /<WalletTopupForm\b/);
    assert.doesNotMatch(code, /createMarketWalletTopup\s*\(/);
    // Top-up is the primary task: always mounted, never behind task tabs, so
    // the draft and idempotency key survive opening the send drawer.
    assert.doesNotMatch(code, /SegmentedControl|task === "topup"/);
  }
  const form = source("components/market/wallet-topup-form.tsx");
  assert.match(form, /!active \|\| !ready \|\| busyRef\.current/);
  assert.match(form, /window\.open\("about:blank", "_blank"\)/);
  assert.match(form, /paymentWindow\.opener = null/);
  assert.match(form, /crypto\.randomUUID\(\)/);
  assert.match(form, /createMarketWalletTopup\(channelId, parsedAmount, attempt\.key, attempt\.quoteId/);
  assert.doesNotMatch(form, /selectedChannel\.displayName|\.gatewayKind/);
});

test("termination actions are scoped to Client records, never wallet or income", () => {
  for (const path of ["components/dashboard/platform-wallet-panel.tsx", "components/dashboard/provider-finance-panel.tsx"]) {
    assert.doesNotMatch(source(path), /ClientTerminationsPanel|ClientTerminationRecord|ClientTerminationDialog/);
  }
  const client = source("components/dashboard/account-client-section.tsx");
  assert.match(client, /<ClientTerminationRecord\b/);
  assert.equal(client.match(/<ClientTerminationDialog\b/g)?.length, 1, "refreshes update rows without remounting an open dialog");
  const center = source("components/dashboard/account-provider-center.tsx");
  assert.match(center, /<ProviderCenterWorkspace key=\{actor \|\| "anonymous"\}/, "changing account remounts every market read and dialog");
  assert.match(center, /<AccountMarketRecords actor=\{actor\}/);
  assert.match(client, /getCurrentClientSellerItems\(\{ signal \}\)/);
  assert.match(client, /getClientSellerHistory\(page, "", signal\)/);
  assert.match(client, /clientHistoryFocus\(/);
  assert.match(client, /if \(found\) setOpen\(true\)/);
  assert.match(client, /table\(page\.items, historyKey,/);
  assert.match(client, /<ClientReclaimDialog\b/);
  assert.match(client, /cancelOnlineReclaim\(entry\.id\)/);
  const read = source("components/dashboard/use-account-listing-read.ts");
  assert.match(read, /await load\(signal\)/);
  assert.match(read, /controller\.abort\(\)/);
  assert.match(read, /if \(!signal\.aborted\) set\(\(old\) => \(\{ data: keptAfterFailure\(old\.data, cause\), error: true \}\)\)/);
  const inventory = source("lib/client-seller-summary.ts");
  for (const view of ["current", "history"]) assert.ok(inventory.includes(`view: "${view}"`));
  assert.equal(inventory.match(/seller-inventory\?\$\{query\}`, "GET", undefined, signal/g)?.length, 2);
});

test("the account lists daily quota, Token and Client before optional legacy seats", () => {
  const page = source("components/dashboard/account-market-records.tsx");
  assert.deepEqual(Array.from(page.matchAll(/section\("(\w+)"/g), m => m[1]), ["share", "token", "client", "legacy"]);
  assert.match(page, /emptyListingMarkets\(/);
  assert.match(page, /id === "legacy" && !count && !error/);
  assert.match(page, /focusId=\{market === "share" \? focus : null\}/);
  const seats = source("components/dashboard/account-share-section.tsx");
  assert.match(seats, /rowKey=\{\(listing\) => listing\.id\}/);
  assert.match(seats, /focusKey=\{focusId\}/);
  assert.doesNotMatch(seats, /account\.share\.providerEmpty/);
});

test("account reads share seller rules and fetch daily buyers only inside expanded details", () => {
  const daily = source("components/dashboard/account-daily-listings.tsx");
  assert.match(daily, /useDaily<.*>\(enabled \? "me\/offers" : null, version, 60_000\)/);
  assert.match(daily, /renderDetail=\{offer => <OfferBuyers /);
  assert.doesNotMatch(daily.slice(0, daily.indexOf("function OfferBuyers")), /me\/offers\//);
  assert.match(daily, /me\/offers\/\$\{encodeURIComponent\(offer\.id\)\}/);
  assert.match(daily, /workspace: "selling", shareId: offer\.shareId/);
  assert.match(daily, /sellingOutage\(offer, now, w, clock\.at\)/);
  const token = source("components/dashboard/account-token-listings.tsx");
  assert.match(token, /useData<.*>\(enabled \? "me\/supply" : null, version, 60_000\)/);
  assert.match(token, /useData<Ledger>\("me\/earnings\?summaryOnly=true", version, 60_000\)/);
  assert.match(token, /!error && Array\.isArray\(data\?\.summary\)/);
  assert.match(token, /money2\(sum\(rows, "todayUnits"\)\) : "—"/);
  for (const view of [daily, source("components/market/daily/selling.tsx")]) {
    for (const rule of ["listedOffers(", "offerStatus(", "paidBuyers("]) assert.ok(view.includes(rule), rule);
  }
  for (const view of [token, source("components/market/token/selling.tsx")]) {
    for (const rule of ["supplyGroups(", "filter(isListed)", "lead(list)", "supplyState(w, s.reason, s)"]) assert.ok(view.includes(rule), rule);
  }
  assert.doesNotMatch(daily + token, /"POST"|"PUT"|"DELETE"|"PATCH"/);
});

test("record details mount lazily and use stable identity across refreshes", () => {
  const table = source("components/common/expandable-record-table.tsx");
  assert.match(table, /<React\.Fragment key=\{key\}>/);
  assert.match(table, /\{open \? \(/);
  assert.match(table, /\{renderDetail\(row\)\}/);
  assert.match(table, /aria-expanded=\{open\}/);
  assert.match(table, /rootRef\.current\?\.querySelector/);
  assert.match(source("components/dashboard/share-market/share-rental-history.tsx"), /renderDetail=\{\(subscription\) =>/);
  assert.match(source("components/dashboard/account-client-section.tsx"), /renderDetail=\{\(entry\) =>/);
});

test("Share rental tables and accessible labels use the subdomain identity", () => {
  const rentals = source("components/dashboard/share-market/share-rental-history.tsx");
  const shareColumn = rentals.slice(rentals.indexOf('id: "share"'), rentals.indexOf('id: "provider"'));
  assert.match(shareColumn, /title=\{rentalShareLabel\(subscription\)\}>\{rentalShareLabel\(subscription\)\}/);
  assert.equal(rentals.match(/rowLabel=\{rentalShareLabel\}/g)?.length, 1, "history uses the same label as the Share column");
  assert.doesNotMatch(rentals, /(?:subscription|item)\.shareName/);
  assert.match(rentals, /title=\{subscription\.ownerEmail\}>\{subscription\.ownerEmail\}/, "Provider identity stays in its own column");
});

test("navbar actions are lazy and refocus the existing wallet instead of duplicating it", () => {
  const navbar = source("components/layout/navbar-wallet-balance.tsx");
  assert.match(navbar, /React\.lazy/);
  assert.match(navbar, /document\.getElementById\(WALLET_ACTIONS_ID\)/);
  assert.match(navbar, /section\.focus\(\{ preventScroll: true \}\)/);
  assert.match(navbar, /<WalletQuickDialog key=\{actor\}/);
  const quick = source("components/market/wallet-quick-dialog.tsx");
  // Reopening is a new read barrier: the shared snapshot hook resets readiness.
  assert.match(quick, /useWalletSnapshot\(open\)/);
  assert.match(source("components/market/in-place-topup.tsx"), /setReady\(false\)/);
  // The quick dialog only tops up; sending and voucher trading live on the balance page.
  assert.doesNotMatch(quick, /VoucherMarket|WalletTransferPanel/);
});

test("account section labels have both languages", async () => {
  const { accountSectionMessagesEn, accountSectionMessagesZh } = await import("./account-section-messages");
  assert.deepEqual(Object.keys(accountSectionMessagesZh).sort(), Object.keys(accountSectionMessagesEn).sort());
  for (const value of [...Object.values(accountSectionMessagesEn), ...Object.values(accountSectionMessagesZh)]) assert.ok(value.trim());
});

test("account labels have both languages and balance sending does not rename external payment", () => {
  assert.deepEqual(Object.keys(accountMarketMessagesZh).sort(), Object.keys(accountMarketMessagesEn).sort());
  for (const value of [...Object.values(accountMarketMessagesEn), ...Object.values(accountMarketMessagesZh)]) assert.ok(value.trim());
  assert.equal(walletPolicyMessagesEn["walletTransfer.confirm"], "Send {amount}");
  assert.equal(walletPolicyMessagesZh["walletTransfer.confirm"], "转出 {amount}");
  // An external top-up payment is never called a balance transfer.
  const topupCopy = Object.entries(walletMessagesZh).filter(([key]) => /^walletPage\.(topup|close|continuePay|feeIncluded)/.test(key));
  assert.ok(topupCopy.length > 5);
  for (const [key, value] of topupCopy) assert.doesNotMatch(value, /转账|转出/, key);
});

test("wallet action copy has both languages", async () => {
  const { walletActionsMessagesEn, walletActionsMessagesZh } = await import("./wallet-actions-messages");
  assert.deepEqual(Object.keys(walletActionsMessagesZh).sort(), Object.keys(walletActionsMessagesEn).sort());
  for (const value of [...Object.values(walletActionsMessagesEn), ...Object.values(walletActionsMessagesZh)]) assert.ok(value.trim());
});

test("info hints render above modal dialogs", () => {
  // Hints render in the top layer so a modal <dialog> cannot hide them.
  assert.match(source("components/common/info-hint.tsx"), /setAttribute\("popover", "manual"\)/);
});
