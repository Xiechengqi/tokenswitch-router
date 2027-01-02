import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "@/lib/i18n-all";
import { emptyRouteReason, names } from "./order-text";

test("a running order can limit the remaining balance", () => {
  assert.equal(names((zh) => zh).token_market_balance_busy, "运行中的请求可能用完余额");
  assert.equal(names((_, en) => en).token_market_balance_busy, "Running requests may use up the balance");
});

test("a key reservation has its own reason in both languages", () => {
  assert.equal(names((zh) => zh).token_market_key_busy, "进行中的请求占用了 Key 额度");
  assert.equal(names((_, en) => en).token_market_key_busy, "Running requests are using the key’s spending limit");
});

test("the route list and empty decision explain supplier limits in both languages", () => {
  const zh = names((text) => text);
  const en = names((_, text) => text);
  assert.equal(emptyRouteReason(zh, "token_market_supplier_scope"), "Key 限定的供应商没有卖家");
  assert.equal(emptyRouteReason(en, "token_market_supplier_scope"), "Key's suppliers have no seller");
  assert.equal(emptyRouteReason(zh, "token_market_excluded_sellers"), "只剩买家不再用的卖家");
  assert.equal(emptyRouteReason(en, "token_market_excluded_sellers"), "Only sellers the buyer stopped using");
  assert.equal(emptyRouteReason(en, "market_busy"), "All sellers busy");
  assert.equal(emptyRouteReason(en, "model_temporarily_unavailable"), "No seller available");
  assert.equal(emptyRouteReason(en, "token_market_price_limit"), undefined);
});

test("unadmitted requests show which account limit was reached", () => {
  const zh = names((text) => text);
  const en = names((_, text) => text);
  for (const [code, chinese, english] of [
    ["token_market_rate_limit", "每分钟", "rate"],
    ["token_market_parallel_limit", "并发", "simultaneous"],
    ["token_market_drop_limit", "免费断开", "unpaid"],
  ]) {
    assert.ok(emptyRouteReason(zh, code)?.includes(chinese));
    assert.ok(emptyRouteReason(en, code)?.includes(english));
  }
});

test("an empty route keeps the reason for a site or buyer pause", () => {
  const zh = names((text) => text);
  const en = names((_, text) => text);
  assert.equal(emptyRouteReason(zh, "market_closed"), messages["zh-CN"]["market.token.closed"]);
  assert.equal(emptyRouteReason(en, "token_market_buyer_paused"), messages.en["market.token.buyerPaused"]);
});
