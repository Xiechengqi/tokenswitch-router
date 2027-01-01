import assert from "node:assert/strict";
import test from "node:test";
import type { Item } from "@/components/market/daily/model";
import { marketTarget, takeIntent } from "@/components/market/daily/route";
import { signInTarget } from "@/components/market/personal-link";
import type { KeyInfo, Spend } from "@/components/market/token/common";
import { offerFrom } from "@/components/market/token/usage-view";
import { homeFirstCall, keySetupHref } from "./home-first-call";

const token = { open: true, models: 1, lowestPpm: 90000, trial: { model: "org/a+b", supplier: "other" } };
const share = { open: true, offers: 2, from30: 1200, trial: { offerId: "sdo_abc-1", dailyUsd: 35, usdMicros: 1_250_000, count: 2 } };
const guide = { token, share, client: null, families: [] };
const trial = { remainingUnits: "864000", expiresMs: null, used: false };
const spend: Spend = { level: "out", availableUnits: "0", hoursLeft: null, perDayUnits: "0", trial };
const key = { state: "active", lastUsedMs: null } as KeyInfo;
const fresh = { guide, hasMine: false, subscriptions: 0, hadSeat: false, keys: [], spend, failed: false, dismissed: false };
const params = (href: string) => new URL(href, "https://router.test").searchParams;

test("no key opens the exact trial supplier or the daily trial once", () => {
  const first = homeFirstCall(fresh);
  assert.equal(first?.step, "trial");
  assert.ok(first.trials.token && first.trials.share);
  const offer = params(first.trials.token);
  assert.equal(offerFrom(offer), "other/org/a+b");
  assert.equal(offer.get("use"), "calls");
  assert.equal(offerFrom(new URLSearchParams({ model: "org/a+b" })), "_/org/a+b");
  assert.equal(first.trials.share.amount, "$1.25");
  const link = params(first.trials.share.href);
  const item = { id: "sdo_abc-1", whole: false } as Item;
  assert.equal(marketTarget(link, [item]).linked, item);
  assert.deepEqual(takeIntent(link), { action: "trial", offerId: item.id, dailyUsd: 35, whole: false, days: 30, start: undefined });
  assert.equal(takeIntent(link), null);
});

test("an unused key leads to setup, a successful call or started trial ends the guide", () => {
  assert.equal(homeFirstCall({ ...fresh, keys: [key] })?.step, "setup");
  assert.equal(signInTarget("token", params(keySetupHref)), "keys");
  assert.equal(homeFirstCall({ ...fresh, keys: [key, { ...key, lastUsedMs: 1 }] }), undefined);
  for (const t of [{ ...trial, expiresMs: 123 }, { ...trial, used: true }]) {
    assert.equal(homeFirstCall({ ...fresh, spend: { ...spend, trial: t } }), undefined);
  }
});

test("only available trials are shown, with no strip when neither is offered", () => {
  const onlyToken = homeFirstCall({ ...fresh, guide: { ...guide, share: { ...share, trial: null } } });
  assert.ok(onlyToken?.trials.token && !onlyToken.trials.share);
  const onlyShare = homeFirstCall({ ...fresh, spend: { ...spend, trial: null } });
  assert.ok(onlyShare?.trials.share && !onlyShare.trials.token);
  assert.equal(homeFirstCall({ ...fresh, guide: { ...guide, token: null } })?.step, "trial");
  const closed = { ...guide, token: { ...token, open: false }, share: { ...share, trial: null } };
  for (const keys of [[], [key]]) assert.equal(homeFirstCall({ ...fresh, guide: closed, keys }), undefined);
});

test("personal items, even ended subscriptions, failed reads and dismissal hide the strip", () => {
  for (const change of [
    { hasMine: true }, { subscriptions: 1 }, { subscriptions: undefined }, { hadSeat: true }, { hadSeat: undefined }, { failed: true },
    { guide: undefined }, { keys: undefined }, { spend: undefined },
  ]) assert.equal(homeFirstCall({ ...fresh, ...change }), undefined);
  assert.equal(homeFirstCall({ ...fresh, dismissed: true })?.step, null);
});
