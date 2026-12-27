import assert from "node:assert/strict";
import test from "node:test";
import { outageMessage, sellingOutage, subscriptionOutage } from "./messages";
import { downFirst, HOUR, type Offer, type Subscription, type Words } from "./model";

const zh: Words = (a) => a;
const en: Words = (_, b) => b;
const active = { kind: "paid", status: "active", outage: true, outageSinceMs: 0, outageReason: "offline" } as Subscription;

test("an interruption explains the seller's problem without repeating an exit or renewal notice", () => {
  const cn = subscriptionOutage(active, zh)!;
  assert.match(cn.title, /设置没错/);
  assert.match(cn.detail, /设备离线.*自动退款/);
  assert.equal(cn.action, "先用 Token 市场");
  assert.match(subscriptionOutage(active, en)!.detail, /offline.*refunds/);
  for (const change of [
    { outage: false }, { outageReason: undefined }, { exit: { allowed: true } },
    { status: "renewing" }, { status: "ended" }, { kind: "trial" },
  ]) assert.equal(subscriptionOutage({ ...active, ...change } as Subscription, zh), undefined);
});

test("seller cards allow missing fields and use the affected count and known reset", () => {
  const offer = { outage: true, buyers: 9, affectedBuyers: 2 } as Offer;
  const at = (ms: number) => String(ms);
  assert.equal(sellingOutage(offer, HOUR, en, at), undefined);
  Object.assign(offer, { outageReason: "quota_blocked", outageSinceMs: 0, outageResetMs: 888 });
  assert.match(sellingOutage(offer, HOUR, zh, at)!.title, /额度用完.*1 小时.*2 位/);
  assert.match(sellingOutage(offer, HOUR, en, at)!.fix, /888/);
  assert.match(sellingOutage({ ...offer, outageReason: "required_app_disabled", outageResetMs: null }, HOUR, zh, at)!.fix, /API 开关/);
});

test("only the seller sees the remedy and each UTC day settles separately", () => {
  const p = { share: "studio-pro", reason: "authentication_failed", role: "provider", affectedBuyers: 4 };
  assert.match(outageMessage("share_daily_down", p, zh)!.title, /studio-pro 停服：上游拒绝/);
  assert.match(outageMessage("share_daily_down", p, en)!.detail, /4.*Sign in again/);
  const buyer = { ...p, role: "buyer", downMs: 26 * HOUR };
  assert.doesNotMatch(outageMessage("share_daily_down", buyer, zh)!.detail, /登录|authentication_failed/);
  assert.match(outageMessage("share_daily_back", buyer, en)!.detail, /26 h.*each UTC day/);
  assert.match(outageMessage("share_daily_back", buyer, zh)!.detail, /26 小时.*逐日/);
});

test("what is down comes first and the rest keeps its order", () => {
  const list = [1, 2, 3, 4].map((id) => ({ id, outage: id > 2 }));
  assert.deepEqual(downFirst(list).map((item) => item.id), [3, 4, 1, 2]);
});
