import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { interpolate, type AppLocale } from "@/lib/i18n";
import { messages } from "@/lib/i18n-all";
import { chatSystemEventText } from "./chat-system-event";
import { nextChatCursor, sortRooms } from "./client-chat-helpers";
import { chatResizeScrollTop, chatScrollTop } from "./client-chat-room-panel";

function notice(locale: AppLocale, changes?: unknown, subdomain = "coding--sample") {
  return chatSystemEventText({
    messageKind: "market_event",
    eventType: "share_provider_changed",
    eventPayload: { subdomain, shareName: "owner@example.com", changes },
    body: "old body",
  }, (key, values) => interpolate(messages[locale][key], values), locale);
}

test("one public sentence per app in either language, using the Share subdomain", () => {
  const changes = [
    { app: "claude", change: "added" },
    { app: "codex", change: "switched", from: "OpenAI", to: "WorkBuddy" },
    { app: "gemini", change: "removed" },
  ];
  assert.equal(notice("en", changes),
    "coding--sample: Added Claude. coding--sample: Codex provider changed from OpenAI to WorkBuddy. coding--sample: No longer offers Gemini.");
  assert.equal(notice("zh-CN", changes),
    "coding--sample：新增 Claude。coding--sample：Codex 的供应商从 OpenAI 换成 WorkBuddy。coding--sample：不再提供 Gemini。");
});

test("equal, missing and unsafe types, missing subdomain and legacy events", () => {
  const switched = { app: "codex", change: "switched" };
  const same = [{ ...switched, from: "OpenAI", to: "OpenAI" }];
  assert.equal(notice("zh-CN", same), "coding--sample：Codex 换了另一个 OpenAI 供应商。");
  assert.equal(notice("en", same), "coding--sample: Codex moved to another OpenAI provider.");
  assert.equal(notice("en", [switched]), "coding--sample: Codex provider changed.");
  assert.equal(notice("zh-CN", [{ ...switched, from: "OpenAI" }], ""), "Share：Codex 换了供应商。");
  assert.equal(notice("en", [{ ...switched, from: "private@example.com", to: "OpenAI" }], "owner@example.com"),
    "Share: Codex provider changed.");
  assert.equal(notice("zh-CN"), "供应商或模型绑定已变更。");
  assert.equal(notice("en", []), "Provider or model binding changed.");
});

test("Share presence in messages and previews uses bilingual summaries and keeps legacy text", () => {
  for (const [eventType, oldZh, oldEn] of [
    ["service_offline", "Share 服务已确认离线。", "Share service is confirmed offline."],
    ["service_recovered", "Share 服务已恢复。", "Share service has recovered."],
  ]) {
    const render = (locale: AppLocale, eventPayload?: Record<string, unknown>, body = "old body") =>
      chatSystemEventText({ messageKind: "market_event", eventType, eventPayload, body },
        (key, values) => interpolate(messages[locale][key], values), locale);
    const payload = { summary: "English summary.", summaryZh: "中文摘要。" };
    assert.equal(render("zh-CN", payload), payload.summaryZh);
    assert.equal(render("en", payload), payload.summary);
    assert.equal(render("zh-CN", { summary: "old market summary" }), oldZh);
    assert.equal(render("en", { summary: "old market summary" }), oldEn);
    assert.equal(render("zh-CN"), oldZh);
    assert.equal(render("en", { summaryZh: " " }), oldEn);
    assert.equal(render("zh-CN", { summaryZh: 1 }), oldZh);
    assert.equal(render("en", { summaryZh: payload.summaryZh }, payload.summary), payload.summary);
    assert.equal(render("en", { summaryZh: payload.summaryZh }, ""), oldEn);
  }
});

test("advance through hidden tails only after the last forward page, never backwards", () => {
  const empty = { latestSeq: 91, hasMore: false, messages: [] };
  const page = { ...empty, messages: [{ seq: 31 }, { seq: 37 }], hasMore: true };
  assert.equal(nextChatCursor(20, page, "after"), 37);
  assert.equal(nextChatCursor(37, empty, "after"), 91);
  assert.equal(nextChatCursor(91, empty, "after"), 91);
  assert.equal(nextChatCursor(20, { ...page, hasMore: false }, "after"), 91);
  assert.equal(nextChatCursor(20, { ...empty, hasMore: true }, "after"), 20);
  assert.equal(nextChatCursor(0, empty, "latest"), 91);
  assert.equal(nextChatCursor(0, page, "latest"), 91);
  assert.equal(nextChatCursor(120, page, "latest"), 120);
  assert.equal(nextChatCursor(120, empty, "after"), 120);
  // A row can arrive between sampling latestSeq and reading the page.
  assert.equal(nextChatCursor(0, { ...empty, messages: [{ seq: 92 }] }, "after"), 92);
});

test("rooms sort by unread count, then newest visible message, with missing times last in each group", () => {
  const room = {
    installationId: "sample", clientLabel: "sample", status: "active", canPost: false, readOnly: true,
    latestSeq: 123, unreadCount: 0,
  };
  const rooms = sortRooms([
    { ...room, id: "empty", lastMessageAt: null },
    { ...room, id: "older", latestSeq: 99, lastMessageAt: "2026-01-03T00:00:00Z" },
    { ...room, id: "recent", latestSeq: 77, lastMessageAt: "2026-01-04T00:00:00Z" },
    { ...room, id: "unread", unreadCount: 1, lastMessageAt: "2026-01-02T00:00:00Z" },
    { ...room, id: "most-unread", unreadCount: 2, lastMessageAt: "2026-01-01T00:00:00Z" },
  ]);
  assert.deepEqual(rooms.map((item) => item.id), ["most-unread", "unread", "recent", "older", "empty"]);
});

test("opening a room and sending target the bottom of the committed list", () => {
  const pending = { kind: "bottom", roomId: "a", signal: null } as const;
  const scroll = { scrollHeight: 3000, clientHeight: 430, scrollTop: 0 };
  assert.equal(chatScrollTop({ ...pending, focus: true }, "a", scroll), 2570);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollHeight: 3100 }), 2670);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollHeight: 430 }), 0);
});

test("incoming messages follow only readers within 80px of the previous bottom", () => {
  const pending = { kind: "follow", roomId: "a", signal: null, previousHeight: 1000 } as const;
  const scroll = { scrollHeight: 1600, clientHeight: 400, scrollTop: 600 };
  assert.equal(chatScrollTop(pending, "a", scroll), 1200);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollTop: 521 }), 1200);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollTop: 520 }), null);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollTop: 0 }), null);
});

test("prepending preserves the reading position even if the browser already anchored it", () => {
  const pending = { kind: "prepend", roomId: "a", signal: null, previousHeight: 1000, previousTop: 30 } as const;
  const scroll = { scrollHeight: 1600, clientHeight: 400, scrollTop: 30 };
  assert.equal(chatScrollTop(pending, "a", scroll), 630);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollTop: 630 }), 630);
  assert.equal(chatScrollTop(pending, "a", { ...scroll, scrollHeight: 960 }), 0);
});

test("a room switch or an aborted request discards pending scroll and focus", () => {
  const controller = new AbortController();
  const pending = { kind: "bottom", roomId: "a", signal: controller.signal, focus: true } as const;
  const scroll = { scrollHeight: 1200, clientHeight: 400, scrollTop: 0 };
  assert.equal(chatScrollTop(pending, "b", scroll), null);
  controller.abort();
  assert.equal(chatScrollTop(pending, "a", scroll), null);
});

test("chat resizes follow the previous bottom until the reader scrolls up", () => {
  const scroll = { scrollHeight: 1500, scrollTop: 1000, clientHeight: 463 };
  assert.equal(chatResizeScrollTop(500, scroll), 1037);
  assert.equal(chatResizeScrollTop(500, { ...scroll, clientHeight: 380 }), 1120);
  assert.equal(chatResizeScrollTop(463, { ...scroll, scrollTop: 1037, clientHeight: 500 }), 1000);
  assert.equal(chatResizeScrollTop(500, { ...scroll, scrollTop: 921 }), 1037);
  assert.equal(chatResizeScrollTop(500, { ...scroll, scrollTop: 920 }), null);
  assert.equal(chatResizeScrollTop(463, { ...scroll, scrollTop: 500, clientHeight: 500 }), null);
  assert.equal(chatResizeScrollTop(463, scroll), null);
});
