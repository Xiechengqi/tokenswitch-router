import assert from "node:assert/strict";
import test from "node:test";
import { interpolate } from "@/lib/i18n";
import en from "@/lib/i18n-catalogs/en/market";
import zh from "@/lib/i18n-catalogs/zh-CN/market";
import { firstToken, outputRate, seconds, timingText } from "./speed";

const text = (messages: typeof en | typeof zh): Parameters<typeof seconds>[0] =>
  (key, values) => interpolate(messages[key as keyof typeof en], values);

test("speed summaries use seconds and only round long latencies to whole seconds", () => {
  assert.equal(firstToken(text(zh), 400), "首字 0.4 秒");
  assert.equal(seconds(text(en), 9900), "9.9 s");
  assert.equal(seconds(text(zh), 10000), "10 秒");
  assert.equal(seconds(text(en), 14600), "15 s");
  assert.equal(outputRate(text(zh), 84.9), "85 Token/秒");
});

test("receipts omit absent stages and report replacements independently of timing", () => {
  const timing = { waitedMs: 300, firstMs: 1200, totalMs: 14600 };
  assert.equal(timingText(text(zh), { timing, attempts: 2 }), "排队 0.3 秒 · 首字 1.2 秒 · 共 14.6 秒 · 换过 1 次账号");
  assert.equal(timingText(text(en), { timing: { ...timing, waitedMs: 0 }, attempts: 1 }), "First token 1.2 s · 14.6 s total");
  assert.equal(timingText(text(zh), { timing: { ...timing, waitedMs: 0, firstMs: null }, attempts: 1 }), "共 14.6 秒");
  assert.equal(timingText(text(en), { attempts: 1 }), "");
});
