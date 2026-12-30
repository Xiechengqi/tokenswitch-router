import assert from "node:assert/strict";
import test from "node:test";
import * as jsqr from "jsqr";
import { plainAmount } from "./market-vouchers";
import { qrByteCapacity } from "./qr-code";
import { qrRgba, receiveQrKind } from "./receive-qr";

type Decode = typeof jsqr.default;
const decode = (typeof jsqr.default === "function" ? jsqr.default : (jsqr.default as { default: Decode }).default) as Decode;

test("a receive code is told apart by its content", () => {
  assert.equal(receiveQrKind("https://qr.alipay.com/fkx000000000000"), "alipay");
  assert.equal(receiveQrKind("wxp://f2f0EXAMPLE"), "wechat");
  for (const text of ["https://qr.alipay.com.example.test/fkx", "http://qr.alipay.com/fkx", "https://example.test/pay", "PayPal"]) {
    assert.equal(receiveQrKind(text), "other", text);
  }
});

test("16 to 24 digits alone are a code that charges the seller", () => {
  for (const length of [16, 18, 24]) assert.equal(receiveQrKind("1".repeat(length)), "payCode");
  assert.equal(receiveQrKind(` ${"1".repeat(18)}\n`), "payCode");
  for (const text of ["1".repeat(15), "1".repeat(25), `T${"1".repeat(17)}`, `${"1".repeat(9)} ${"1".repeat(9)}`]) {
    assert.equal(receiveQrKind(text), "other", text);
  }
});

test("a redrawn code reads back unchanged, on white with four blank modules", () => {
  for (const text of ["https://qr.alipay.com/fkx000000000000", "wxp://f2f0EXAMPLE", "收款给小店，备注订单号", "a1-".repeat(100)]) {
    const { data, width } = qrRgba(text);
    assert.equal(data.length, width * width * 4);
    assert.ok(width >= 400 && width <= 1000, `${width}`);
    assert.equal(decode(data, width, width)?.data, text);
    // At least 4 px per module: the first 16 rows are the quiet zone.
    assert.ok(data.subarray(0, 16 * width * 4).every((value) => value === 255));
  }
});

test("content too long for level M falls back to L, and beyond that is refused", () => {
  const text = "a".repeat(qrByteCapacity(40, "M") + 1);
  const { data, width } = qrRgba(text);
  assert.equal(decode(data, width, width)?.data, text);
  assert.throws(() => qrRgba("a".repeat(qrByteCapacity(40, "L") + 1)));
});

test("the copied amount has no symbol or separators", () => {
  assert.equal(plainAmount(3600), "36.00");
  assert.equal(plainAmount(123_456_705), "1234567.05");
  assert.equal(plainAmount(7), "0.07");
});
