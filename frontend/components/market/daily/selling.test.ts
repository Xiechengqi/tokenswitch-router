import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import React, { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { messages } from "@/lib/i18n-all";
import type { ShareMarketSeat } from "@/lib/types";
import { leftoverNotice } from "./messages";
import { DAY, listedOffers, newBuyerQuota, type ListingEdit, type Offer, type Policy, type Words } from "./model";
import { Edit, Listing } from "./selling";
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
const policy: Policy = {
  version: 1, salesEnabled: true, minDailyUsd: 15, maxBuyers: 10, maxParallel: 10,
  outageMinutes: 10, outageFailures: 3, trialUsdMicros: 1_000_000, trialHours: 2,
};
const small = offer("small", { totalDailyUsd: 30, soldDailyUsd: 20, soldParts: [20], minDailyUsd: 15, availableDailyUsd: 10 });
const full = offer("full", { totalDailyUsd: 190, soldDailyUsd: 150, soldParts: Array(10).fill(15), buyers: 10, availableDailyUsd: 40 });

test("only a positive, unsellable remainder needs an explanation and the overview excludes it", () => {
  for (const [item, rules, reason, available] of [
    [{ ...small, availableDailyUsd: 15 }, policy, null, 15],
    [small, policy, "sold_out", 0],
    [{ ...small, availableDailyUsd: 0 }, policy, null, 0],
    [{ ...small, minDailyUsd: 10 }, policy, "sold_out", 0],
    [{ ...small, minDailyUsd: 10 }, undefined, null, 10],
    [small, undefined, "sold_out", 0],
    [full, policy, "buyers_full", 0],
    [{ ...full, availableDailyUsd: 10 }, policy, "buyers_full", 0],
    [full, undefined, null, 40],
    [{ ...small, whole: true }, policy, null, 0],
  ] as const) {
    const quota = newBuyerQuota(item, rules);
    assert.equal(quota.leftoverReason, reason);
    assert.equal(sellingOverview([item], summary, rules)?.available, available);
    assert.equal(!!leftoverNotice(item, quota, zh), !!reason);
  }
});

test("an actionable shortfall ranks last and never flags a paused listing or one at the buyer limit", () => {
  for (const w of [zh, en]) {
    const items = [full, { ...small, minDailyUsd: 10 }, { ...small, id: "paused", status: "paused" as const },
      { ...small, id: "down", ...issues[0] }, offer("unstable", issues[6])];
    const rows = sellingRows(items, now, w, policy);
    const { matching, attentionCount } = filterSelling(rows, "", true, w);
    assert.equal(attentionCount, 3);
    assert.deepEqual(matching.map(row => row.offer.id), ["down", "unstable", "small"]);
    assert.equal(matching[0].attention?.text, w("Client 离线等 2 件", "Client offline +1"));
    assert.equal(matching[2].attention?.text, w("剩 $10/天，新买家买不了", "$10 a day left, below the minimum"));
  }
});

test("a shortfall adds an issue only when the seller can lower the minimum or raise the total", () => {
  const account = { ...load, account: { ...load.account, shares: 2, listedDailyUsd: 100 }, advice: null };
  const capacity = (dailyUsd: number) => ({ dailyUsd, windowDays: 7, usedMilli: 800, observedMs: now });
  const cases: [Offer, ListingEdit | undefined][] = [
    [{ ...small, minDailyUsd: 25, totalDailyUsd: 40, availableDailyUsd: 20 }, { minDailyUsd: 20 }],
    [{ ...small, minDailyUsd: 20, totalDailyUsd: 35, availableDailyUsd: 15, load: issues[5].load }, { minDailyUsd: 15 }],
    [small, { totalDailyUsd: 35 }],
    [{ ...small, minDailyUsd: 10 }, { totalDailyUsd: 35, minDailyUsd: 15 }],
    [{ ...small, minDailyUsd: 25 }, { totalDailyUsd: 45 }],
    [{ ...small, load: account, capacity: capacity(105) }, { totalDailyUsd: 35 }],
    [{ ...small, load: account, capacity: capacity(100) }, undefined],
    [{ ...small, load: { ...account, advice: { kind: "full" } } }, undefined],
    [{ ...small, load: { ...account, advice: { kind: "over" } } }, undefined],
    [{ ...small, totalDailyUsd: 99_995 }, { totalDailyUsd: 100_000 }],
    [{ ...small, totalDailyUsd: 100_000 }, undefined],
    [full, undefined],
  ];
  for (const [item, expected] of cases) {
    const notice = leftoverNotice(item, newBuyerQuota(item, policy), en);
    assert.ok(notice);
    assert.deepEqual(notice.prefill, expected);
    assert.equal(!!notice.action, !!expected);
    const rows = sellingRows([item], now, en, policy);
    if (item.load?.advice?.kind === "full") {
      // The capacity warning is a separate, higher-priority issue.
      assert.equal(rows[0].attention?.text, expected ? "Near capacity +1" : "Near capacity");
    } else {
      assert.equal(filterSelling(rows, "", true, en).attentionCount, expected ? 1 : 0);
    }
  }
});

test("without policy the expanded row still explains the shortfall but offers no edit or attention", () => {
  const notice = leftoverNotice(small, newBuyerQuota(small), zh);
  assert.ok(notice);
  assert.equal(notice.prefill, undefined);
  assert.equal(sellingRows([small], now, zh)[0].attention, undefined);
});

for (const [locale, w] of [["zh-CN", zh], ["en", en]] as const) {
  test(`expanded listings explain unsellable quota and replace only the room suggestion in ${locale}`, ctx => {
    const useState = React.useState;
    ctx.mock.method(React, "useState", (initial: unknown) => useState(initial === "en" ? locale : initial));
    const listing = (item: Offer) => renderToStaticMarkup(createElement(LocaleProvider, {
      children: createElement(Listing, { offer: item, policy, shop: [], focused: false, reviews: { settled: true, reload() {} }, changed() {} }),
    }));
    const title = w("剩下的 $10/天不到最低 $15/天，新买家买不了。", "The remaining $10 a day is below the $15 minimum, so new buyers can’t take it.");
    const add = w("现在的买家可以加购。", " Current buyers can add it.");
    for (const item of [small, { ...small, status: "paused" as const }, { ...small, ...issues[0] }]) {
      const html = listing(item);
      assert.ok(html.includes(title + add));
      assert.ok(html.includes(w(">剩 $10/天<", ">$10 a day left<")));
      assert.ok(html.includes(w("总量加到 $35/天", "Raise the total to $35")));
    }
    assert.ok(!listing({ ...small, status: "closed" }).includes(title));
    const empty = listing({ ...small, totalDailyUsd: 10, minDailyUsd: 10, soldParts: [], soldDailyUsd: 0, buyers: 0 });
    assert.ok(empty.includes(title) && !empty.includes(add));
    assert.ok(empty.includes(w("最低 $15/天", "from $15 a day")));
    assert.ok(!empty.includes(w("最低 $10/天", "from $10 a day")));
    assert.ok(listing(full).includes(w("已有 10 个买家，到了本站上限。剩下的 $40/天只能卖给现在的买家。",
      "This Share has 10 buyers, the site limit. Only they can take the remaining $40 a day.")));

    const room = {
      capacity: { dailyUsd: 350, windowDays: 7, usedMilli: 800, observedMs: now },
      load: { ...load, advice: { kind: "room" as const, addDailyUsd: 50 } },
    };
    const raise = messages[locale]["shareMarket.load.raise"];
    assert.ok(listing(offer("sellable", room)).includes(raise));
    for (const [left, min, action] of [
      [10, 15, w("总量加到 $305/天", "Raise the total to $305")],
      [20, 25, w("最低改成 $20/天", "Lower the minimum to $20")],
    ] as const) {
      const html = listing(offer("room", { ...room, minDailyUsd: min, availableDailyUsd: left, soldDailyUsd: 300 - left, soldParts: [300 - left] }));
      assert.ok(html.includes(action));
      assert.ok(!html.includes(raise) && !html.includes(w("还能多挂", "can list $50")));
      assert.ok(html.includes("$350") && html.includes(w("账号已挂 $300/天", "$300 a day listed on this account")));
    }
  });

  test(`editing the total or minimum updates the warning without disabling save in ${locale}`, ctx => {
    const useState = React.useState;
    ctx.mock.method(React, "useState", (initial: unknown) => useState(initial === "en" ? locale : initial));
    for (const [totalDailyUsd, minDailyUsd, soldDailyUsd, warn] of [
      [30, 15, 20, true], [35, 15, 20, false], [35, 20, 20, true], [40, 20, 20, false],
      [20, 15, 20, false], [15, 15, 20, false], [10, 10, 0, false],
    ] as const) {
      const children = createElement(Edit, {
        offer: { ...small, soldDailyUsd, soldParts: soldDailyUsd ? [soldDailyUsd] : [] },
        initial: { totalDailyUsd, minDailyUsd }, policy, peers: [], close() {}, done() {},
      });
      const html = renderToStaticMarkup(createElement(LocaleProvider, { children }));
      const left = totalDailyUsd - soldDailyUsd;
      assert.equal(html.includes(w(`这样会剩 $${left}/天，不到最低，新买家买不了。`,
        `This would leave $${left} a day, below the minimum for new buyers.`)), warn);
      assert.ok(html.includes(w("<button>保存</button>", "<button>Save</button>")));
    }
  });
}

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
