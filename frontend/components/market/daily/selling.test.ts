import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { ShareMarketSeat } from "@/lib/types";
import { DAY, listedOffers, type Offer, type Words } from "./model";
import { filterSelling, hasRefunds, listingExpanded, listingSales, linkedDeparture, oldSeatRows, relistHint, sellingOverview, sellingRows, sellingTarget } from "./selling-model";

const zh: Words = (a) => a;
const en: Words = (_, b) => b;
const now = 10 * DAY;

const seat = (status: string, subscription?: string) => ({
  status, readOnly: status === "retired", subscription: subscription ? { status: subscription } : undefined,
}) as ShareMarketSeat;
const seats = (status: string, ...items: ShareMarketSeat[]) => ({
  id: "listing", shareId: "share", shareName: "Studio", status, seats: items,
});

test("old seat rows prefer the trimmed subdomain and fall back to the Share name when blank", () => {
  const listing = seats("active", seat("available"));
  assert.equal(oldSeatRows([{ ...listing, subdomain: "  studio-a  " }])[0].shareName, "studio-a");
  assert.equal(oldSeatRows([{ ...listing, subdomain: "   " }])[0].shareName, listing.shareName);
});

test("only active old listings without outstanding rentals can switch to daily quota", () => {
  assert.deepEqual(oldSeatRows([seats("active", seat("available"), seat("retired", "released"), seat("disabled"))]), [
    { id: "listing", shareId: "share", shareName: "Studio", free: 1, rented: 0, canSwitch: true },
  ]);
  for (const [state, subscription] of [
    ["occupied", "active"], ["reserved", "grant_pending"], ["revoking", "revoke_pending"],
    ["revoking", "revoke_failed"], ["occupied", "billing_suspended"],
    ["reserved"], ["occupied"], ["revoking"],
  ]) {
    const busy = seat(state, subscription);
    const [active] = oldSeatRows([seats("active", seat("available"), busy)]);
    assert.equal(active.free, 1);
    assert.equal(active.rented, 1);
    assert.equal(active.canSwitch, false);
    const [closed] = oldSeatRows([seats("closed", seat("disabled"), busy)]);
    assert.equal(closed.free, 0);
    assert.equal(closed.rented, 1);
    assert.equal(closed.canSwitch, false);
  }
});

test("stopped seats without a live subscription drop out, including failed grants and history", () => {
  assert.deepEqual(oldSeatRows([
    seats("closed"), seats("closed", seat("available"), seat("disabled")),
    seats("closed", seat("retired", "released"), seat("occupied", "grant_failed")),
  ]), []);
  const [row] = oldSeatRows([seats("active", seat("occupied", "active"), seat("reserved", "grant_pending"), seat("retired", "released"))]);
  assert.equal(row.rented, 2);
  assert.equal(row.canSwitch, false);
});

const offer = (id: string, fields: Partial<Offer> = {}): Offer => ({
  id, shareId: id, shareName: id, status: "active", revision: 1, providerType: "codex", appType: "codex",
  providerIdentity: null, subscriptionLevel: "ChatGPT Pro", models: [], fixedModel: null,
  totalDailyUsd: 300, minDailyUsd: 30, soldDailyUsd: 60, availableDailyUsd: 240, soldParts: [60],
  rateMilli: 50, trialEnabled: false, whole: false, buyers: 1, capacity: null, uptimeMilli: null,
  outage: false, escrowUnits: "0", creditedUnits: "0", refundedUnits: "0", ...fields,
});
const load = {
  days: 7, todayPicos: "0", avgPicos: "0", peakPicos: "0",
  account: { shares: 1, soldDailyUsd: 60, listedDailyUsd: 300, peakPicos: "0" },
};
const ending = { kind: "account", atMs: now + 3 * DAY, buyers: 1, lastEndMs: now + 8 * DAY } as const;
const failure = { atMs: now - 7 * DAY, reason: "client_silent", amountUnits: "100" } as const;
const issues: Partial<Offer>[] = [
  { outage: true, outageSinceMs: now - DAY, outageReason: "share_offline" },
  { orderWaiting: { count: 2, amountUnits: "100", deadlineMs: now + DAY } },
  { orderFailure: failure },
  { contentImpact: { changes: [], buyers: 1, exitAtMs: null, refundUnits: "0" } },
  { ending },
  { load: { ...load, advice: { kind: "full" } } },
  { steady: false, uptimeMilli: 894 },
];

test("only the latest closed listing of the selected Share explains what carries over", () => {
  const last = offer("last", { shareId: "one", status: "closed", buyers: 0, uptimeMilli: 683, watchedMs: DAY, steady: false });
  const earlier = { ...last, id: "first", uptimeMilli: 950, steady: true };
  const others = [{ ...last, status: "active" as const }, { ...last, status: "paused" as const }, { ...last, shareId: "two" }];
  assert.equal(relistHint(others, "one", zh), undefined);
  assert.equal(relistHint([{ ...last, uptimeMilli: null }, earlier], "one", en), undefined);
  assert.equal(relistHint([{ ...last, watchedMs: undefined }], "one", zh), undefined);
  const items = [...others, last, earlier];
  assert.equal(relistHint(items, "one", zh), "这个 Share 近 7 天可用 68.3%，重新上架后照样显示。低于 95%，会标「常中断」。");
  assert.equal(relistHint(items, "one", en), "This Share was up 68.3% over the last 7 days. That stays after you relist it. Below 95% it is marked as often down.");
  assert.equal(relistHint([earlier], "one", zh), "这个 Share 近 7 天可用 95.0%，重新上架后照样显示。");
});

test("selling orders issues by severity, preserves ties and puts paused offers last", () => {
  const ranked = issues.map((fields, index) => offer(String(index), fields));
  const original = [offer("z"), offer("paused", { ...issues[0], status: "paused" }), ...ranked.slice().reverse(),
    offer("a"), offer("again", issues[2])];
  const rows = sellingRows(listedOffers(original), now, zh);
  assert.deepEqual(rows.map(row => row.offer.id), ["0", "1", "2", "again", "3", "4", "5", "6", "z", "a", "paused"]);
  assert.equal(original[0].id, "z");
  assert.equal(rows.filter(row => row.attention).length, 9);
  assert.equal(rows[0].attention?.danger, true);
  assert.equal(rows[1].attention?.danger, false);
  assert.match(rows[2].attention!.text, /没开通.*退/);
  assert.match(rows[7].attention!.text, /89.4%/);
});

test("only the most urgent issue is named and the count includes it", () => {
  const several = offer("all", Object.assign({}, ...issues));
  for (const w of [zh, en]) {
    const [first] = sellingRows([several], now, w);
    assert.equal(first.attention?.text, w("Client 离线等 7 件", "Client offline +6"));
    assert.equal(first.attention?.danger, true);
    for (const issue of issues) assert.ok(sellingRows([offer("one", issue)], now, w)[0].attention?.text);
  }
});

test("expired failures, neutral or stale endings, idle advice and spare room are quiet", () => {
  const quiet = [
    offer("new"), offer("steady", { steady: true }), offer("old", { orderFailure: { ...failure, atMs: failure.atMs - 1 } }),
    offer("soon", { ending: { ...ending, atMs: ending.atMs + 1 } }),
    offer("past", { ending: { ...ending, kind: "share", atMs: now } }),
    offer("idle", { advice: { idleDays: 3, everSold: true, reasons: [], rank: 1, peers: 3 } }),
    offer("room", { load: { ...load, advice: { kind: "room", addDailyUsd: 30 } } }),
  ];
  assert.ok(sellingRows(quiet, now, zh).every(row => !row.attention));
});

const summary = { monthNetUnits: "43200000", pendingUnits: "8640000", buyers: 2, refunded30dUnits: "0" };

test("the overview requires both a listing and a successful summary", () => {
  assert.equal(sellingOverview([], summary), undefined);
  assert.equal(sellingOverview([offer("one")], undefined), undefined);
});

test("daily sales include paused, down and closed commitments but only live stock is for sale", () => {
  const offers = [
    offer("live"), offer("down", issues[0]), offer("paused", { status: "paused" }),
    offer("closed", { status: "closed" }), offer("rented", { whole: true }),
    offer("previous", { shareId: "live", status: "closed" }), // both rows show this Share's sales
  ];
  assert.deepEqual(sellingOverview(offers, summary), { ...summary, sold: 240, available: 240, whole: 1 });
  assert.equal(sellingOverview([offer("whole", { whole: true })], summary)?.sold, 0);
});

test("compact sales name buyers and never expose the nominal size of a whole rental", () => {
  assert.equal(listingSales(offer("x", { soldDailyUsd: 180, buyers: 5 }), zh, String), "$180 / $300 · 5 位买家");
  assert.equal(listingSales(offer("x"), en, String), "$60 / $300 · 1 buyer");
  const whole = offer("rental", { whole: true, rentedUntilMs: now });
  assert.equal(listingSales(whole, zh, () => "1月24日"), "已租到 1月24日");
  assert.equal(listingSales(whole, en, () => "Jan 24"), "Rented until Jan 24");
  assert.equal(listingSales(offer("free", { whole: true, buyers: 0 }), zh, String), "待租");
  assert.equal(listingSales(offer("reserved", { whole: true }), en, String), "Booked");
});

test("deep links find the original paid listing after relisting and keep expiry links aimed at the notice", () => {
  const current = offer("new", { shareId: "same", subscriptionIds: ["s2"] });
  const previous = offer("old", { shareId: "same", status: "closed", ending, subscriptionIds: ["s1"] });
  const rows = [current, previous];
  assert.equal(sellingTarget(rows), undefined);
  assert.equal(sellingTarget(rows, "same"), previous);
  assert.equal(sellingTarget(rows, "same", "s1"), previous);
  assert.equal(sellingTarget(rows, "same", "s2"), current);
  assert.equal(sellingTarget(rows, undefined, "s1"), previous);
  assert.equal(sellingTarget(rows, "other", "s1"), undefined);
  assert.equal(sellingTarget([offer("legacy")], "legacy", "s3")?.id, "legacy");
});

test("only one listing or a link expands automatically, manual choices survive refreshes", () => {
  const a = offer("a"), b = offer("b");
  assert.equal(listingExpanded({}, a.id, 1), true);
  assert.equal(listingExpanded({}, a.id, 2), false);
  assert.equal(listingExpanded({}, a.id, 2, b.id), false);
  assert.equal(listingExpanded({}, b.id, 2, b.id), true);
  assert.equal(listingExpanded({ b: false }, b.id, 1, b.id), false);
  const both = { a: true, b: true };
  assert.equal(listingExpanded(both, "a", 2), true);
  assert.equal(listingExpanded(both, "b", 2), true);
});

test("filters combine across groups, keep the issue count and search only the name and displayed title", () => {
  const rows = sellingRows([
    offer("same", { shareName: "North", ...issues[1], subscriptionLevel: "Claude Pro" }),
    offer("other", { shareName: "North-2" }),
    offer("closed", { status: "closed", ...issues[4] }),
    offer("private", { subscriptionIds: ["secret"], subscriptions: [{ buyerEmail: "buyer@example.org" } as NonNullable<Offer["subscriptions"]>[number]] }),
    offer("last"),
  ], now, en);
  const filter = (query: string, only = false) => filterSelling(rows, query, only, en);
  const ids = (query: string, only = false) => filter(query, only).matching.map(row => row.offer.id);
  assert.equal(filter("", true).attentionCount, 2);
  assert.deepEqual(ids("", true), ["same", "closed"]);
  assert.deepEqual(ids("  noRTH "), ["same", "other"]);
  assert.deepEqual(ids("north", true), ["same"]);
  assert.deepEqual(ids("claude"), ["same"]);
  assert.deepEqual(ids("buyer@example.org"), []);
  assert.deepEqual(ids("secret"), []);
  assert.equal(filter("").searchable, true);
  assert.equal(filterSelling(rows.slice(0, 4), "", false, en).searchable, false);
  assert.equal(filterSelling(rows.slice(-1), "", true, en).matching.length, 1);
  assert.equal(rows.length, 5);
});

test("one refund explanation covers refunded cards and refunds outside the returned page", () => {
  const paidBack = offer("refund", { refundedUnits: "1" });
  assert.equal(hasRefunds([offer("none")], summary), false);
  assert.equal(hasRefunds([paidBack, paidBack], summary), true);
  assert.equal(hasRefunds([paidBack], undefined), true);
  assert.equal(hasRefunds([offer("none")], { ...summary, refunded30dUnits: "1" }), true);
});

test("the daily quota guide documents the seller summary and its detail endpoint", () => {
  const guide = readFileSync(new URL("../../../../docs/share-market/daily-quota.md", import.meta.url), "utf8");
  for (const field of ["me/offers", "summary", ...Object.keys(summary), "me/offers/{id}"]) {
    assert.ok(guide.includes("`" + field + "`"), field);
  }
});

test("a full account only says it sold over capacity when that is what the amounts show", () => {
  const full = offer("full", { ...issues[5], capacity: { dailyUsd: 150, windowDays: 7, usedMilli: 800, observedMs: now } });
  const sold = (soldDailyUsd: number) => {
    const item = { ...full, load: { ...full.load!, account: { ...load.account, soldDailyUsd } } };
    return sellingRows([item], now, zh)[0].attention?.text;
  };
  assert.equal(sold(150), "快到上限，先别多卖");
  assert.equal(sold(180), "已售超过估算，先别多卖");
});

test("pausing new rentals also disables the group shortcut on the selling page", () => {
  const selling = readFileSync(new URL("./selling.tsx", import.meta.url), "utf8");
  assert.match(selling, /isDisabled=\{rentalsPaused\} onPress=\{startGroup\}/);
});

test("active buyers take precedence, then departures, then the visible Share or the missing listing notice", () => {
  const retired = offer("retired", { shareId: "s", status: "closed", buyers: 0, subscriptionIds: [], departedIds: ["gone", "duplicate"] });
  const active = offer("current", { shareId: "s", subscriptionIds: ["live", "duplicate"], departedIds: ["left"] });
  const closed = offer("used", { status: "closed", subscriptionIds: ["still-here"], departedIds: ["last"] });
  const all = [retired, active, closed];
  const visible = (focus?: string, buyer?: string) => listedOffers(all, linkedDeparture(all, focus, buyer));
  assert.deepEqual(visible(), [active, closed]);
  assert.deepEqual(visible("s", "duplicate"), [active, closed]);
  assert.equal(sellingTarget(all, "s", "duplicate"), active);
  assert.equal(sellingTarget(visible("s", "left"), "s", "left"), active);
  assert.equal(sellingTarget(visible("used", "last"), "used", "last"), closed);
  assert.equal(sellingTarget(visible("s", "gone"), "s", "gone"), retired);
  assert.equal(sellingTarget(visible(undefined, "gone"), undefined, "gone"), retired);
  assert.equal(sellingTarget(visible("s", "old"), "s", "old"), active);
  assert.equal(sellingTarget(visible("other", "gone"), "other", "gone"), undefined);
  assert.equal(sellingTarget(listedOffers([retired]), "s", "expired"), undefined);
  // A new buyer on the same Share is counted for both rows in the list API.
  assert.deepEqual(listedOffers([{ ...retired, buyers: 1 }, active]), [active]);
  assert.equal(linkedDeparture(all, "s", "live"), undefined);
});
