import assert from "node:assert/strict";
import test from "node:test";
import { actual, actualText, burnTimes, honest, priceText, quotaCovers } from "./actual-price";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;

test("a price without a finding reads as before", () => {
  assert.equal(priceText(22_000, null, zh), "0.22 折");
  assert.equal(priceText(22_000, undefined, en), "97.8% off");
  assert.equal(actualText(22_000, null, zh), "");
  assert.equal(actual(22, null), actual(22, 1000));
});

test("a finding adds about what the price comes to", () => {
  assert.equal(priceText(22_000, 2400, zh), "标价 0.22 折 · 实际约 0.53 折");
  assert.equal(priceText(22_000, 2400, en), "Listed 97.8% off · about 94.7% off in practice");
  assert.equal(actualText(500_000, 1234, zh), "实际约 6.17 折");
  for (const burn of [2000, 90_000]) {
    assert.equal(actualText(500_000, burn, zh), "实际不比官方价便宜");
    assert.equal(actualText(500_000, burn, en), "no cheaper than the official price");
  }
});

test("a quota covers less, down to under one cent", () => {
  assert.equal(quotaCovers(30, 2419), "$12.40");
  assert.equal(quotaCovers(3000, 1050), "$2,857.14");
  assert.equal(quotaCovers(5, 1_000_000), null);
  assert.deepEqual([2400, 108_500, 1000_000, 1050].map(burnTimes), ["2.4", "108.5", "1,000", "1.05"]);
});

test("offers with a finding count only among themselves", () => {
  const items = [{ id: 1, burnMilli: 2000 }, { id: 2, burnMilli: null }, { id: 3 }];
  assert.deepEqual(honest(items).map((i) => i.id), [2, 3]);
  assert.deepEqual(honest(items.slice(0, 1)).map((i) => i.id), [1]);
  assert.deepEqual(honest([]), []);
});
