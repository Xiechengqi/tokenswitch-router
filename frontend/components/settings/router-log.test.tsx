import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { interpolate, messages } from "@/lib/i18n-all";
import type { MessageKey, MessageValues } from "@/lib/i18n";
import { addLiveLog, logIssueText, logResultsText, parseRouterLog, routerLogParams } from "@/lib/router-log";
import { formatDateTime } from "@/lib/utils";
import { RouterLogRow } from "./router-log-row";

test("history sends the selected scope, literal trimmed search and cursor", () => {
  assert.equal(routerLogParams("problems", "  ").toString(), "scope=problems");
  const query = routerLogParams("all", "  [ID]&+?  ", "a-2-3:12");
  assert.deepEqual(Object.fromEntries(new URLSearchParams(query.toString())), {
    scope: "all", q: "[ID]&+?", before: "a-2-3:12",
  });
  assert.equal(routerLogParams("all").toString(), "scope=all");
});

test("live search keeps the newest 1000 matches and ignores replayed positions only", () => {
  const lines = Array.from({ length: 1000 }, (_, i) => ({ id: String(1000 - i), line: "ID=a.b" }));
  assert.equal(addLiveLog(lines, lines[10], "id=A.b"), lines);
  assert.equal(addLiveLog(lines, { id: "1001", line: "ID=axb" }, "id=A.b"), lines);
  const next = addLiveLog(lines, { id: "1001", line: "ID=a.b" }, "id=A.b");
  assert.equal(next.length, 1000);
  assert.equal(next[0].id, "1001");
  assert.equal(next[999].id, "2");
});

const time = "2026-12-27T08:00:01.987654Z";
for (const locale of ["zh-CN", "en"] as const) {
  const zh = locale === "zh-CN";
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const page = { lines: [], nextBefore: null, searchedTo: null };
  const searchedTo = new Date(2026, 11, 27, 8, 0).toISOString();

  test(`empty logs, partial searches and exhausted searches in ${locale}`, () => {
    assert.equal(logResultsText(t, "problems", "", page), zh ? "没有警告或错误。" : "No warnings or errors.");
    assert.equal(logResultsText(t, "all", "", page), zh ? "没有日志。" : "No log entries.");
    assert.equal(logResultsText(t, "problems", "e1", { ...page, searchedTo }), zh ? "没有找到。" : "No matches.");
    const partial = { ...page, nextBefore: "a-b-c:42", searchedTo };
    assert.equal(logResultsText(t, "all", "e1", partial),
      zh ? "没有找到。已查到 12-27 08:00。" : "No matches. Searched back to 12-27 08:00.");
    assert.equal(logResultsText(t, "all", "e1", { ...partial, lines: [{ id: "1", line: "e1" }] }),
      zh ? "已查到 12-27 08:00。" : "Searched back to 12-27 08:00.");
  });

  test(`disconnection, stale cursor and read failures in ${locale}`, () => {
    assert.equal(logIssueText(t, "disconnected"), zh ? "已断开，正在重新连接" : "Disconnected. Reconnecting…");
    assert.equal(logIssueText(t, "expired"), zh ? "日志已轮转，请重新查询。" : "The log has rotated. Search again.");
    assert.equal(logIssueText(t, "readFailed"), zh ? "读取日志失败，请重试。" : "Could not read the log. Please try again.");
  });

  test(`tracing time, level, wrapped text and raw fallback in ${locale}`, () => {
    for (const level of ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"]) {
      const content = "router: request failed error_id=abc";
      const line = `${time}  ${level} ${content}`;
      assert.deepEqual(parseRouterLog(line), { time, level, content });
      const html = renderToStaticMarkup(<RouterLogRow line={line} locale={locale} />);
      assert.ok(html.includes(formatDateTime(time, locale)));
      assert.ok(html.includes(level) && html.includes(content));
      assert.match(html, /overflow-wrap:anywhere/);
    }
    const raw = "unparsed  WARN  still here <raw>";
    assert.deepEqual(parseRouterLog(raw), { time: null, level: null, content: raw });
    const fallback = renderToStaticMarkup(<RouterLogRow line={raw} locale={locale} />);
    assert.ok(fallback.includes("unparsed  WARN  still here &lt;raw&gt;"));
    assert.ok(!fallback.includes("<time"));
  });
}
