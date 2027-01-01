import "@/lib/heroui-test-stub";
import { messages } from "@/lib/i18n-all";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement, type ContextType, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AuthProvider } from "@/components/auth/auth-provider";
import { ClientChatProvider } from "@/components/chat/client-chat";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { Adjust } from "./adjust";
import { DailyBuyer } from "./common";
import { DAY, HOUR, subscriptionDetailPath, type Claim, type Subscription } from "./model";
import { Subscriptions } from "./subscriptions";
import { OverflowSettings } from "./overflow";
import { RentalPauseNotice } from "./workspace";

const now = Date.now();
const paid: Subscription = {
  id: "a", offerId: "offer", shareId: "first", shareName: "Sunny", status: "active", kind: "paid", revision: 1,
  appType: "codex", providerType: "codex_oauth", providerIdentity: null, subscriptionLevel: "Pro", models: [], fixedModel: null,
  periodSeq: 1, periodDays: 30, nextPeriodDays: 30, allowSevenDays: true, createdMs: now - DAY,
  periodStartMs: now - DAY, periodEndMs: now + 29 * DAY, resetsAtMs: now + HOUR, usedTodayPicos: "2000000000000",
  currentDailyUsd: 30, nextDailyUsd: 30, nextMinDailyUsd: 15, lockedRateMilli: 100, refundedUnits: "0",
  renewal: { rateMilli: 100, amountUnits: "777600000", priced: true, needsConfirmation: false, termChanged: false,
    confirmed: false, declined: false, deadlineMs: null },
  parallelLimit: 5, whole: false, account: null, capacity: null, pending: null, expansion: null,
  outage: false, exit: null, trialEndsMs: null, endReason: null,
};
const other = { ...paid, id: "b", shareId: "second", shareName: "Rain" };
const claim: Claim = { id: "issue", day: Math.floor(now / DAY) - 1, openedMs: now, reason: "Missing reply",
  response: "manual", resolution: null, resolvedMs: null, note: null };
const resolved: Claim = { ...claim, response: "refund", resolution: "refund", resolvedMs: now, facts: { amountUnits: "8640000" } };

function renderBuyer(children: ReactNode, value: ContextType<typeof DailyBuyer>) {
  const buyer = createElement(DailyBuyer.Provider, { value }, children);
  const auth = createElement(AuthProvider, { children: createElement(ClientChatProvider, { children: buyer }) });
  return renderToStaticMarkup(createElement(LocaleProvider, { children: auth }));
}

function cards(items: Subscription[], focus?: string, autoAdjust?: string, tokenPaused?: ContextType<typeof DailyBuyer>["tokenPaused"]) {
  const noop = () => {};
  const list = createElement(Subscriptions, { loading: false, offers: [], changed: noop, open: noop, shop: noop, buy: noop, focus, autoAdjust });
  const html = renderBuyer(list, { items, tokenPaused });
  const articles = html.match(/<article\b[\s\S]*?<\/article>/g);
  assert.ok(articles);
  return articles;
}

test("a Token pause keeps limits and quota actions without suggesting funding or activation", () => {
  const overflow = { revision: 1, limitUsd: 5, outOfBalance: true, outage: true };
  const down: Subscription = { ...paid, outage: true, outageReason: "offline", overflow };
  const used = { ...paid, usedTodayPicos: "30000000000000" };
  for (const tokenPaused of ["market_closed", "buyer_paused"] as const) {
    const render = (s: Subscription) => cards([s], undefined, undefined, tokenPaused)[0];
    const why = messages.en[`shareMarket.overflow.why.${tokenPaused}`];
    const normal = render({ ...paid, overflow });
    assert.ok(normal.includes(why));
    assert.match(normal, /\$5/);
    const offline = render(down);
    assert.ok(offline.includes(why));
    assert.match(offline, /Seller offline.*Requests will fail/);
    const exhausted = render({ ...used, overflow, expansion: { availableDailyUsd: 45, rateMilli: 100, days: 29 } });
    assert.match(exhausted, /Requests stopped.*Add quota, starts now.*See where it went/);
    for (const card of [normal, offline, exhausted, render(used), render({ ...down, overflow: null }),
      render({ ...down, overflow: { ...overflow, outage: false } })]) {
      assert.doesNotMatch(card, /href="\/token-market\/"|Top up|Turn on|Continue pay-as-you-go|Set up automatic pay-as-you-go|paying as you go/i);
    }
    const dialog = renderBuyer(createElement(OverflowSettings, { s: down, close: () => {}, done: () => {} }), { tokenPaused });
    assert.ok(dialog.includes(why));
    assert.match(dialog, /<button[^>]*disabled[^>]*>Save<\/button>/);
    assert.doesNotMatch(dialog, /Top up/);
  }
  assert.match(cards([{ ...down, overflow: { ...overflow, outOfBalance: false } }])[0], /Seller offline, paying as you go/);
});

test("My subscriptions explains a rental pause only when the list has entries", () => {
  const notice = createElement(RentalPauseNotice, { view: "mine" });
  const paused = { rentalsPaused: true };
  assert.equal(renderBuyer(notice, paused), "");
  assert.equal(renderBuyer(notice, { ...paused, items: [] }), "");
  assert.ok(renderBuyer(notice, { ...paused, items: [paid] }).includes(messages.en["market.rentalsPaused"]));
  assert.equal(renderBuyer(notice, { rentalsPaused: false, items: [paid] }), "");
});

test("the quota dialog explains a rental pause in place of the seller's remaining quota", () => {
  const sub = { ...paid, expansion: { availableDailyUsd: 45, rateMilli: 100, days: 29 } };
  const dialog = createElement(Adjust, { sub, close: () => {}, done: () => {} });
  const paused = renderBuyer(dialog, { rentalsPaused: true });
  assert.ok(paused.includes(messages.en["market.rentalsPaused"]));
  assert.doesNotMatch(paused, /The seller has/);
  const open = renderBuyer(dialog, { rentalsPaused: false });
  assert.match(open, /The seller has \$45 a day left\./);
  assert.ok(!open.includes(messages.en["market.rentalsPaused"]));
});

function checkToggle(html: string, expanded: boolean) {
  const toggle = html.match(/<button\b[^>]*aria-controls="([^"]+)"[^>]*>[^<]*/);
  assert.ok(toggle);
  assert.ok(toggle[0].includes(`aria-expanded="${expanded}"`));
  assert.ok(toggle[0].includes(expanded ? "Collapse" : "Details"));
  assert.ok(html.includes(`id="${toggle[1]}"`));
}

test("one running subscription opens, two fold and links open only their target", () => {
  const [one] = cards([paid, { ...other, status: "ended" }]);
  checkToggle(one, true);
  assert.match(one, /<dl\b.*At once.*Next period/);
  assert.match(one, /h-28 rounded-lg bg-slate-50/);
  for (const card of cards([paid, other])) checkToggle(card, false);
  for (const adjust of [undefined, "usage", "1", "overflow"]) {
    const [a, b] = cards([paid, other], other.id, adjust);
    checkToggle(a, false);
    checkToggle(b, true);
    assert.match(b, /Rain.*Next period/);
  }
});

test("a trial counts toward folding but keeps its own actions together without a toggle", () => {
  const [a, trial] = cards([paid, { ...other, kind: "trial", trialEndsMs: now + HOUR, seller: { installationId: "seller", contacts: [] } }]);
  checkToggle(a, false);
  assert.match(trial, /Buy it.*Contact seller.*<\/header>.*trial quota/);
  assert.doesNotMatch(trial, /aria-expanded/);
});

test("folding keeps reminders, open claims and savings while hiding details and settings", () => {
  const s: Subscription = {
    ...paid, latestClaim: claim, everUsed: false, overflow: { revision: 1, limitUsd: 5 },
    allowWebSearch: true, renewal: { ...paid.renewal!, allowWebSearch: false },
    fit: { unused: false, days: 7, peakPicos: "2000000000000", dailyUsd: 15, savingUnits: "86400000" },
    speed: { model: null, firstMsP50: null, successMilli: 990, tokensPerSecP50: null, samples: 5, slow: false },
    queueToday: { queued: 1, longestMs: 1000, missed: 0 },
    maintenance: { startMs: now + HOUR, endMs: now + 2 * HOUR, reason: "upgrade" },
    officialLimits: { state: "tight", runsOutMs: null, observedMs: now, windows: [{ name: "five_hour", usedMilli: 940, resetsAtMs: now + HOUR }] },
  };
  const [closed] = cards([s, other]);
  for (const text of ["Connect", "Change quota", "Maintenance", "official 5-hour limit", "No calls yet", "Web search ends at renewal",
    "Requests will still stop", "Turn on", "$28.00 left", "resets in", "Claim for", "Withdraw", "save $10.00", "No thanks"]) {
    assert.ok(closed.includes(text), text);
  }
  assert.doesNotMatch(closed, /<dl\b|Usage by day|h-28|Give a colleague|Web search is unavailable|My last 7 days|Requests queued today|When quota runs out|refunded this period/);
  const [opened] = cards([s]);
  for (const text of ["Give a colleague", "Web search is unavailable", "My last 7 days", "Requests queued today", "When quota runs out", "Withdraw", "save $10.00"]) {
    assert.ok(opened.includes(text), text);
  }
});

test("the summary flags shortfalls, refunds and downtime but leaves resolved claims in details", () => {
  const s: Subscription = { ...paid, latestClaim: resolved, refundedUnits: "4665600", renewal: { ...paid.renewal!, shortfallUnits: "1" },
    exit: { allowed: false, reason: null, continuousMs: 0, requiredMs: DAY, weekMs: HOUR + 37 * 60_000 } };
  const [closed] = cards([s, other]);
  assert.match(closed, /Renews .*\$90\.00 · .*font-semibold text-amber-800">Insufficient balance<\/span> · \$0\.54 refunded this period · Down 1 h 37 min in the last 7 days/);
  assert.doesNotMatch(closed, /Claim for|Missing reply|Withdraw/);
  assert.match(cards([s])[0], /Claim for .*Refunded.*Missing reply/);
});

test("a folded card keeps the usage shortcut or the whole Share's account limits", () => {
  const [low, whole] = cards([
    { ...paid, usedTodayPicos: "25000000000000" },
    { ...other, whole: true, account: { allowancePicos: "0", violations: [], today: {
      selfPicos: "0", selfRequests: 0, renterPicos: "2000000000000", renterRequests: 1, receivedMs: now,
      windows: [{ name: "five_hour", usedMilli: 700, resetsAtMs: now + HOUR }],
    } } },
  ]);
  assert.match(low, /Daily quota low.*See where it went.*\$5\.00 left/);
  assert.match(whole, /Cancel at the end.*used today, no quota.*Official 5-hour limit.*70% used/);
  assert.doesNotMatch(whole, /resets in|At once/);
});

test("a folded card skips detail polling unless the latest claim could conceal an older open one", () => {
  assert.equal(subscriptionDetailPath(paid, false), null);
  assert.equal(subscriptionDetailPath({ ...paid, latestClaim: null }, false), null);
  assert.equal(subscriptionDetailPath(paid, true), "me/subscriptions/a");
  for (const latestClaim of [claim, resolved]) {
    assert.equal(subscriptionDetailPath({ ...paid, latestClaim }, false), "me/subscriptions/a");
  }
});
