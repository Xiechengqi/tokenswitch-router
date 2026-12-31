import assert from "node:assert/strict";
import test from "node:test";
import { conversationText, readMode, saveMode, usageMode, type Conversation } from "./conversation";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const at = (day: number, hour: number, minute: number) => new Date(2026, 11, day, hour, minute).getTime();
const now = at(31, 16, 0);
const row: Conversation = {
  id: "d".repeat(24), keyIds: ["one", "two"], models: ["gpt-6.3-astra"], tool: null,
  firstMs: at(31, 14, 2), lastMs: at(31, 15, 31),
  requests: 128, tokens: 1_200_000, paidUnits: "10713600", failed: 0, active: 0,
};

test("usage starts with conversations, remembers an explicit choice per buyer and tolerates blocked storage", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const values = new Map<string, string>();
  try {
    Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
    } });
    assert.equal(readMode("a"), "conversations");
    saveMode("a", "requests");
    assert.equal(readMode("a"), "requests");
    assert.equal(readMode("b"), "conversations");
    saveMode("a", "conversations");
    assert.equal(readMode("a"), "conversations");
    Object.defineProperty(globalThis, "localStorage", { configurable: true, get() { throw new Error("blocked"); } });
    assert.doesNotThrow(() => saveMode("a", "requests"));
    assert.equal(readMode("a"), "conversations");
  } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});

test("order links, a typed order ID and a status each show requests", () => {
  const view = (receipt = "", search = "", status = "") => usageMode("conversations", receipt, search, status);
  assert.equal(view(), "conversations");
  assert.equal(view("tm_" + "a".repeat(32)), "requests");
  assert.equal(view("", "tm_x"), "requests");
  assert.equal(view("", "", "refunded"), "requests");
  assert.equal(view("", "  "), "conversations");
  assert.equal(usageMode("requests", "", "", ""), "requests");
});

test("tool or model, compact tokens, money and optional status in both languages", () => {
  const text = conversationText(row, zh, "zh-CN", row.models[0], now);
  assert.equal(text.title, "GPT-6.3 Astra");
  assert.equal(text.tokens, "1.2M");
  assert.equal(text.requests, "128 次请求");
  assert.equal(text.summary, "这次对话：14:02–15:31，128 次，$1.24");
  assert.deepEqual([text.note, text.failed, text.active], ["", "", ""]);
  const multiple = { ...row, models: [...row.models, "other"], failed: 3, active: 1 };
  const first = conversationText(multiple, zh, "zh-CN", row.models[0], now);
  assert.deepEqual([first.title, first.note, first.failed, first.active],
    ["GPT-6.3 Astra 等 2 个", "含其他模型", "失败 3 次", "进行中"]);
  const second = conversationText(multiple, en, "en-US", row.models[0], now);
  assert.deepEqual([second.title, second.note, second.failed, second.active],
    ["GPT-6.3 Astra + 1 more", "Includes other models", "3 failed", "In progress"]);
  assert.equal(second.summary, "Conversation · 14:02–15:31 · 128 requests · $1.24");
  const tool = conversationText({ ...multiple, tool: "Claude Code", paidUnits: "53568" }, en, "en-US");
  assert.deepEqual([tool.title, tool.note, tool.paid], ["Claude Code", "", "$0.0062"]);
});

test("crossing local midnight names both days, untagged UTC buckets show a date", () => {
  const late = { ...row, firstMs: at(30, 23, 10), lastMs: at(31, 1, 22) };
  assert.equal(conversationText(late, zh, "zh-CN", "", now).time, "12月30日 23:10 – 今天 01:22");
  assert.equal(conversationText(late, en, "en-US", "", now).time, "Dec 30 23:10 – Today 01:22");
  const other = { ...late, id: "d20818:key-id", tool: "Codex" };
  const cn = conversationText(other, zh, "zh-CN", "", now);
  const us = conversationText(other, en, "en-US", "", now);
  assert.deepEqual([cn.title, cn.time], ["零散请求", "12月31日"]);
  assert.deepEqual([us.title, us.time], ["Other requests", "Dec 31"]);
});
