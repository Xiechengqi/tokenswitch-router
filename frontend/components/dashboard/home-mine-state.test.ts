import assert from "node:assert/strict";
import test from "node:test";
import { DAY, type Offer, type SellerSubscription, type Subscription, type Words } from "@/components/market/daily/model";
import { canConnect, subscriptionLimit } from "@/components/market/daily/subscription-state";
import type { ShareView } from "@/lib/types";
import { guideCollapsed, homeMineState, homeSelling, homeSubscriptions, ownedShares } from "./home-mine-state";

const zh: Words = text => text;
const en: Words = (_, text) => text;
const now = 10 * DAY;
const sub = (id: string, overrides: Partial<Subscription> = {}) => ({
  id, shareName: id, status: "active", kind: "paid", currentDailyUsd: 15, nextDailyUsd: 15,
  resetsAtMs: now + DAY, usedTodayPicos: "0", outage: false, everUsed: true, ...overrides,
} as Subscription);
const offer = (id: string, overrides: Partial<Offer> = {}) => ({
  id, shareId: id, shareName: id, status: "active", buyers: 0, outage: false, ...overrides,
} as Offer);

test("sort by attention, first use, low quota, then API order without changing the source", () => {
  const first = sub("first", { everUsed: false });
  const low = sub("low", { usedTodayPicos: "12000000000000" });
  const down = sub("down", { outage: true });
  const normal = [sub("b"), sub("a")];
  const items = [...normal, low, first, down];
  const buyer = homeSubscriptions(items, now, zh);
  assert.equal(buyer.count, 5);
  assert.deepEqual(buyer.cards, [down, first, low]);
  assert.equal(buyer.more, "另有 2 份");
  assert.deepEqual(items, [...normal, low, first, down]);
  assert.deepEqual(homeSubscriptions([...normal, low], now, en).cards, [low, ...normal]);
});

test("paused, approval and exhausted subscriptions need attention, including after the first three", () => {
  const paused = sub("paused", { status: "renewing" });
  const urgent = [sub("approval", { renewal: { needsConfirmation: true } as Subscription["renewal"] }),
    sub("exhausted", { usedTodayPicos: "15000000000000" }), sub("down", { outage: true })];
  const first = sub("first", { everUsed: false });
  assert.deepEqual(homeSubscriptions([first, paused], now, zh).cards, [paused, first]);
  const items = [first, ...urgent, paused];
  assert.deepEqual(homeSubscriptions(items, now, zh).cards, urgent);
  assert.equal(homeSubscriptions(items, now, zh).more, "另有 2 份，其中 1 份需要处理");
  assert.equal(homeSubscriptions([...urgent, paused], now, en).more, "1 more subscription · 1 needs attention");
  assert.equal(homeSubscriptions([...urgent, paused, urgent[0]], now, en).more, "2 more subscriptions · 2 need attention");
});

test("ended and closing trials are past, paid closing, pending and active trials still count", () => {
  const past = [sub("ended", { status: "ended" }), sub("trial", { kind: "trial", status: "closing" })];
  assert.equal(homeMineState({ subscriptions: past, owned: [] }, now, zh).visible, false);
  const running = [sub("starting", { status: "pending" }), sub("trial", { kind: "trial" }), sub("closing", { status: "closing" })];
  const result = homeSubscriptions([...past, ...running], now, en);
  assert.deepEqual(result.cards, running);
  assert.equal(result.more, "");
  assert.equal(canConnect(running[0]), false);
  assert.equal(canConnect(running[1]), true);
  assert.equal(subscriptionLimit(running[1], { trialUsdMicros: 1_250_000 }), 1.25);
});

test("whole Shares have no daily meter or low quota priority", () => {
  const whole = sub("whole", { whole: true, usedTodayPicos: "90000000000000" });
  assert.equal(subscriptionLimit(whole), null);
  const normal = sub("normal");
  assert.equal(subscriptionLimit(normal), 15);
  assert.deepEqual(homeSubscriptions([normal, whole], now, en).cards, [normal, whole]);
});

test("a successful connection keeps the trigger reachable until it loses focus", () => {
  const items = ["a", "b", "c", "d"].map(id => sub(id));
  assert.deepEqual(homeSubscriptions(items, now, zh, "d").cards.map(s => s.id), ["a", "b", "d"]);
  assert.deepEqual(homeSubscriptions(items, now, zh).cards.map(s => s.id), ["a", "b", "c"]);
});

test("guide defaults to expanded for guests and empty accounts, explicit choices win", () => {
  for (const [visitor, hasMine] of [["guest", false], ["empty", false], ["buyer", true]] as const) {
    assert.equal(guideCollapsed(null, hasMine), hasMine, visitor);
    assert.equal(guideCollapsed("invalid", hasMine), hasMine, visitor);
    assert.equal(guideCollapsed("1", hasMine), true, visitor);
    assert.equal(guideCollapsed("0", hasMine), false, visitor);
  }
});

test("seller counts use the market summary, omit retired listings and never name buyers", () => {
  const closed = offer("retired", { status: "closed" });
  assert.equal(homeSelling({ items: [closed] }, now, zh), undefined);
  const empty = offer("zero");
  assert.equal(homeSelling({ items: [empty] }, now, en)?.text, "1 listing · 0 buyers");
  const paid = { ...sub("paid"), buyerEmail: "private@example.test" } as SellerSubscription;
  const one = offer("one", { status: "closed", buyers: 1, subscriptions: [paid, { ...paid, status: "ended" }, { ...paid, kind: "trial" }] });
  const seller = homeSelling({ items: [closed, one] }, now, en);
  assert.equal(seller?.text, "1 listing · 1 buyer");
  assert.deepEqual(seller?.issues, []);
  assert.doesNotMatch(JSON.stringify(seller), /private@/);
  const data = { items: [one, offer("two", { buyers: 2 })], summary: { buyers: 2 } };
  assert.equal(homeSelling(data, now, en)?.text, "2 listings · 2 buyers");
  assert.equal(homeSelling(data, now, zh)?.text, "挂售中 2 个 · 2 个买家");
});

test("the first two selling alerts keep market priority and their Share links", () => {
  const waiting = offer("waiting", { orderWaiting: { count: 1, amountUnits: "0", deadlineMs: null } });
  const down = offer("broken", { shareId: "shared", outage: true, outageReason: "share_offline", outageSinceMs: now - DAY });
  const third = offer("third", { steady: false, uptimeMilli: 720 });
  assert.equal(homeSelling({ items: [waiting] }, now, en)?.issues.length, 1);
  const data = { items: [third, waiting, down] };
  const seller = homeSelling(data, now, zh)!;
  assert.deepEqual(seller.issues.map(i => i.shareId), ["shared", "waiting"]);
  assert.match(seller.issues[1].text, /^waiting：有订单等 Client 接上/);
  assert.equal(seller.more, "等 3 个");
  assert.equal(homeSelling(data, now, en)?.more, "+1 more");
});

test("failed sources are optional and only the owner's offline or degraded Shares count", () => {
  const share = (id: string, state: string, ownerEmail = "A@example.test") => ({
    shareId: id, subdomain: id, ownerEmail, operationalSummary: { state },
  } as ShareView);
  const healthy = [share("a", "online"), share("b", "disabled"), share("c", "reconnecting")];
  const others = [share("d", "offline", "other@example.test"), share("e", "degraded", "")];
  const email = " a@example.test ";
  const owned = ownedShares([...healthy, ...others], email);
  assert.deepEqual(owned, healthy);
  assert.deepEqual(ownedShares(others, ""), []);
  assert.equal(homeMineState({ owned }, now, zh).visible, false);
  const broken = ["offline", "degraded", "offline", "offline"].map((status, i) => share(String(i), status));
  const owner = homeMineState({ owned: [...owned, ...broken] }, now, en);
  assert.equal(owner.visible, true);
  assert.deepEqual(owner.shares.map(s => s.name), ["0", "1", "2"]);
  assert.equal(owner.moreShares, "+1 more");
  assert.equal(homeMineState({ owned, offers: { items: [offer("a")] } }, now, zh).visible, true);
  // A degraded Share is not repeated next to its own listing alert; an offline one is.
  const alert = (shareId: string) => ({ items: [offer("x", { shareId, steady: false, uptimeMilli: 720 })] });
  assert.deepEqual(homeMineState({ owned: [share("e", "degraded")], offers: alert("e") }, now, en).shares, []);
  assert.equal(homeMineState({ owned: [share("f", "offline")], offers: alert("f") }, now, en).shares.length, 1);
  const buyer = homeMineState({ owned, subscriptions: [sub("a")], offers: undefined, rentals: undefined }, now, en);
  assert.equal(buyer.buyer.count, 1);
  assert.equal(buyer.visible, true);
  assert.equal(homeMineState({ owned, rentals: 1 }, now, en).client, "Renting 1 Client");
  assert.equal(homeMineState({ owned, rentals: 3 }, now, en).client, "Renting 3 Clients");
  assert.equal(homeMineState({ owned, rentals: 3 }, now, zh).visible, true);
});
