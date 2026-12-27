import assert from "node:assert/strict";
import test from "node:test";
import type { Supply } from "./common";
import { lead, listingMessage, supplyState } from "./supply-state";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const row = (reason: string, patch: Partial<Supply> = {}) =>
  ({ authorized: true, selected: true, reason, ...patch }) as Supply;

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
