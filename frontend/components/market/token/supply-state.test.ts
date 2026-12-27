import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { Supply } from "./common";
import { busyHint, lead, listingMessage, listingParallel, supplyState } from "./supply-state";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const row = (reason: string, patch: Partial<Supply> = {}) =>
  ({ authorized: true, selected: true, reason, ...patch }) as Supply;

test("only a new listing starts at three or the Share's lower limit", () => {
  for (const [limit, expected] of [[0, "3"], [1, "1"], [2, "2"], [8, "3"]] as const)
    assert.equal(listingParallel(row("eligible", { authorized: false, shareParallelLimit: limit })), expected);
  const existing = row("ready", { policy: { tokenPeriod: "day", parallelLimit: 1 } });
  assert.equal(listingParallel(existing), "1");
  assert.equal(listingParallel(row("ready", { policy: { tokenPeriod: "day" } })), "");
});

test("only small listings show today's market-wide missed requests", () => {
  const listing = (parallelLimit: number) =>
    row("ready", { busyToday: 4, policy: { tokenPeriod: "day", parallelLimit } });
  assert.match(busyHint(zh, listing(1))!, /市场.*4 次请求.*调高并发/);
  assert.match(busyHint(en, listing(2))!, /market missed 4 requests.*all sellers were busy/);
  assert.equal(busyHint(en, listing(3)), undefined);
  assert.equal(busyHint(en, { ...listing(1), busyToday: 0 }), undefined);
  assert.equal(busyHint(zh, { ...listing(2), authorized: false }), undefined);
});

test("finance review stays neutral and usage rejection explains the unpaid order in both languages", () => {
  assert.equal(supplyState(zh, "finance_review").tone, "idle");
  assert.match(supplyState(zh, "finance_review").fix!, /你不用操作/);
  assert.match(supplyState(en, "finance_review").fix!, /automatically/);
  assert.match(supplyState(zh, "usage_rejected").fix!, /该单未向买家收费/);
  assert.match(supplyState(en, "usage_rejected").fix!, /not charged/);
  for (const w of [zh, en]) {
    for (const code of ["usage_rejected", "account_refused", "provider_unavailable", "health", "listing_ended"]) {
      assert.equal(supplyState(w, code).fix, listingMessage(w, code));
    }
  }
});

test("the scope is explicit only when supplied, including for older Routers", () => {
  const share = row("suspended", { blockScope: "share" });
  const seller = row("suspended", { blockScope: "seller" });
  assert.match(supplyState(zh, share.reason, share).fix!, /这个 Share/);
  assert.match(supplyState(en, seller.reason, seller).fix!, /all your Shares/);
  assert.doesNotMatch(supplyState(zh, "suspended").fix!, /站长|全部|联系/);
  assert.equal(supplyState(en, "future_reason").label, "future_reason");
  assert.equal(listingMessage(en, "unknown"), undefined);
  assert.match(supplyState(zh, "grant_limit", row("grant_limit", { policy: { tokenPeriod: "lifetime" } })).fix!, /累计/);
});

test("an unselected model cannot hide a stop, but one selected model can take orders", () => {
  const denied = row("model_denied");
  const other = row("eligible", { selected: false });
  assert.equal(lead([other, denied]).reason, "model_denied");
  assert.equal(lead([denied, row("ready")]).reason, "ready");
  assert.equal(lead([row("reconfirm", { selected: false, schedule: {
    scheduleRevision: 1, plan: null, open: false, windows: [], ended: { reason: "source_changed", atMs: 1 },
  } })]).reason, "listing_ended");
});

test("custom-source review actions and states are written in both languages", () => {
  assert.match(listingMessage(zh, "verification_expired")!, /申请核验」提交给站长/);
  assert.match(listingMessage(en, "verification_expired")!, /Ask for review/);
  assert.match(listingMessage(zh, "verification_revoked")!, /申请核验」重新提交/);
  assert.match(listingMessage(en, "verification_revoked")!, /Ask for review/);
  const seller = readFileSync(new URL("./source-review.tsx", import.meta.url), "utf8");
  for (const text of [
    "申请核验", "Ask for review", "已于 ", "Asked on ",
    " 申请核验，结果会通知你", " for review; you will be told the result", "撤回", "Withdraw", "未通过：", "Declined: ",
    "写明上游是谁、怎么证明模型是真的。不要填 API Key。",
    "Say who the upstream is and how the model can be checked. Never enter an API key.",
    "提交申请", "Submit request",
  ]) assert.ok(seller.includes(text), text);
  const owner = readFileSync(new URL("./custom-sources.tsx", import.meta.url), "utf8");
  for (const text of ["待核验", "Needs review", "核验", "Review", "不通过", "Decline", "不通过原因", "Reason"]) {
    assert.ok(owner.includes(text), text);
  }
});
