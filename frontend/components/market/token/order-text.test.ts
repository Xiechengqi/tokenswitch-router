import assert from "node:assert/strict";
import test from "node:test";
import { emptyRouteReason, names } from "./order-text";

test("a running order can limit the remaining balance", () => {
  assert.equal(names((zh) => zh).token_market_balance_busy, "运行中的请求可能用完余额");
  assert.equal(names((_, en) => en).token_market_balance_busy, "Running requests may use up the balance");
});

test("the route list and empty decision explain supplier limits in both languages", () => {
  const zh = names((text) => text);
  const en = names((_, text) => text);
  assert.equal(emptyRouteReason(zh, "token_market_supplier_scope"), "Key 限定的供应商没有卖家");
  assert.equal(emptyRouteReason(en, "token_market_supplier_scope"), "Key's suppliers have no seller");
  assert.equal(emptyRouteReason(en, "market_busy"), "All sellers busy");
  assert.equal(emptyRouteReason(en, "model_temporarily_unavailable"), "No seller available");
  assert.equal(emptyRouteReason(en, "token_market_price_limit"), undefined);
});
