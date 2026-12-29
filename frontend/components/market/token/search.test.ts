import assert from "node:assert/strict";
import test from "node:test";
import { keySearch, searchRange, searchReason, searchText } from "./search";
import type { Words } from "./common";

const zh: Words = (s) => s;
const en: Words = (_, s) => s;

test("web search defaults on only for a new key", () => {
  assert.equal(keySearch(), true);
  assert.equal(keySearch({}), false);
  assert.equal(keySearch({ allowWebSearch: false }), false);
  assert.equal(keySearch({ allowWebSearch: true }), true);
  assert.match(searchRange(zh, [
    { coefficientPpm: 100_000, searchPicos: "30000000000" },
    { coefficientPpm: 100_000, searchPicos: "10000000000" },
    { coefficientPpm: 300_000, searchPicos: null },
  ]), /^\$0\.001–\$0\.003\/次/);
});

test("one eligible offer enables the listing, otherwise explain the server reason", () => {
  assert.match(searchReason(zh, [{ searchReason: "client_upgrade_required" }]), /升级/);
  assert.match(searchReason(zh, [{ searchReason: "unsupported" }]), /账号不能搜索/);
  assert.match(searchReason(en, [{ searchReason: "no_price" }]), /No search price/);
  assert.equal(searchReason(en, [{ searchReason: "unsupported" }, { searchReason: null }]), "");
});

test("orders distinguish key opt-out, supply, unused tools and successful searches", () => {
  const order = { status: "success" as const };
  assert.equal(searchText(zh, order), "");
  assert.match(searchText(zh, { ...order, searchState: 1 }), /Key 没开/);
  assert.match(searchText(zh, { ...order, searchState: 2 }), /卖家不支持/);
  assert.match(searchText(en, { ...order, searchState: 3 }), /No web searches/);
  assert.equal(searchText(zh, { ...order, searchCount: 2 }), "联网搜索 2 次");
});
