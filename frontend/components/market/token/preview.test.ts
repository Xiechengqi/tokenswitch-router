import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { messages } from "@/lib/i18n-all";
import { readPreview, unavailableText } from "./preview";
import { TrialPane } from "./trial";

test("a trial names its selected supplier even when a cooldown is known", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.equal(unavailableText(zh, "m", "supplier_scope", 5, true, "自定义来源"), "供应商（自定义来源）现在没有 m 的卖家，请换一家。");
  assert.equal(unavailableText(en, "m", "supplier_scope", undefined, false, "Custom source"), "Custom source has no seller of m right now. Choose another supplier.");
  assert.equal(unavailableText(en, "m", "new_reason"), "Service temporarily unavailable. Try again later.");
});

test("a preview says when only sellers the buyer stopped using are left", () => {
  assert.equal(
    unavailableText((zh) => zh, "m", "excluded_sellers", 5, true),
    "除了你不再用的卖家，现在没有别人能提供 m。可在「我的用量」里恢复。",
  );
  assert.equal(
    unavailableText((_, en) => en, "m", "excluded_sellers"),
    "Only sellers you've stopped using can offer m right now. Restore them under My usage.",
  );
});

test("a preview distinguishes busy sellers from absent supply in both languages", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.match(unavailableText(zh, "m", "busy"), /m.*都在忙.*过几秒/);
  assert.match(unavailableText(zh, "m", "no_supply"), /没有卖家.*m/);
  assert.equal(unavailableText(en, "m", "busy"), "All sellers of m are busy right now. Retry in a few seconds.");
  assert.equal(unavailableText(en, "m", "no_supply"), "No seller of m is available right now.");
});

test("preview failures and recoveries use the local language and only validated seconds", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.equal(unavailableText(zh, "m", "seller_failed", 60), "卖家的上游服务出错了，这次没有收费。请重试。");
  assert.equal(unavailableText(en, "m", "seller_failed"), "The seller's upstream service failed. You weren't charged. Please try again.");
  assert.equal(unavailableText(zh, "m", "no_supply", 60), "m 的卖家刚出过错，约 60 秒后恢复。");
  assert.equal(unavailableText(en, "m", "no_supply", 60), "Sellers of m are recovering from an error. Try again in about 60 seconds.");
  assert.equal(unavailableText(zh, "m", "no_supply", 60, true), "m 的卖家暂时接不了单，约 60 秒后恢复。");
  assert.equal(unavailableText(en, "m", "no_supply", 60, true), "Sellers of m can't take orders right now. Try again in about 60 seconds.");
  assert.equal(unavailableText(zh, "m", "busy", 5), "m 的卖家现在都在忙，请过几秒再试。");
  assert.equal(unavailableText(zh, "m", "no_supply", "private"), "目前没有卖家能提供 m。");
  assert.equal(unavailableText(en, "m", undefined), "Service temporarily unavailable. Try again later.");
});

async function read(raw: string, api: import("./common").Api = "responses") {
  const bytes = new TextEncoder().encode(raw);
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      for (const b of bytes) controller.enqueue(Uint8Array.of(b));
      controller.close();
    },
  });
  const output: string[] = [];
  return { done: await readPreview(stream, (s) => output.push(s), api), output };
}
const terminal = 'data: {"type":"response.completed","response":{"status":"completed","output":[]}}\n\n';
test("Token Market preview accepts split characters, comments and multiline SSE", async () => {
  const parts =
    ': keepalive\r\n\r\nevent: response.output_text.delta\r\ndata: {"type":"response.output_text.delta",\r\ndata: "delta":"测试"}\r\n\r\n';
  assert.deepEqual(await read(parts + terminal + "data: [DONE]\n\n"), { done: "completed", output: ["测试"] });
});
test("Token Market preview never reports a broken or conflicting stream as complete", async () => {
  for (const raw of [
    "data: [DONE]\n\n",
    terminal + "data: {",
    terminal + terminal,
    'data: {"type":"response.failed"}\n\n' + terminal,
    "data: invalid\n\n",
  ]) {
    assert.deepEqual(await read(raw), { done: false, output: [] });
  }
});
test("Token Market preview renders text from a terminal-only response", async () => {
  const result = await read(terminal.replace("[]", '[{"content":[{"text":"hello"}]}]'));
  assert.deepEqual(result, { done: "completed", output: ["hello"] });
});
test("Token Market preview keeps an answer cut off by the output limit", async () => {
  const end = (reason: string) =>
    'data: {"type":"response.output_text.delta","delta":"part"}\n\ndata: ' +
    JSON.stringify({
      type: "response.incomplete",
      response: { status: "incomplete", incomplete_details: { reason }, output: [] },
    }) +
    "\n\n";
  assert.deepEqual(await read(end("max_output_tokens")), { done: "truncated", output: ["part"] });
  assert.deepEqual(await read(end("content_filter")), { done: false, output: ["part"] });
});
test("a partial delta is completed exactly once by the final response", async () => {
  const delta = 'data: {"type":"response.output_text.delta","delta":"ans"}\n\n';
  const full = terminal.replace("[]", '[{"content":[{"text":"answer"}]}]');
  assert.deepEqual(await read(delta + full), { done: "completed", output: ["ans", "answer"] });
  assert.equal((await read(delta + full.replace("answer", "other"))).done, false);
});

test("native preview waits for each protocol's terminal frame", async () => {
  const frame = (value: unknown) => "data: " + JSON.stringify(value) + "\n\n";
  const done = "data: [DONE]\n\n";
  const chat = frame({ choices: [{ delta: { content: "你好" }, finish_reason: "stop" }] });
  assert.equal((await read(chat, "chat")).done, false);
  assert.deepEqual(await read(chat + frame({ choices: [], usage: {} }) + done, "chat"), {
    done: "completed",
    output: ["你好"],
  });
  assert.equal((await read(chat + chat + done, "chat")).done, false);
  const msg =
    frame({ type: "content_block_delta", delta: { type: "text_delta", text: "Hello" } }) +
    frame({ type: "message_delta", delta: { stop_reason: "max_tokens" } });
  assert.equal((await read(msg, "messages")).done, false);
  assert.deepEqual(await read(msg + frame({ type: "message_stop" }), "messages"), {
    done: "truncated",
    output: ["Hello"],
  });
  const gem = frame({
    candidates: [{ content: { parts: [{ thought: true, text: "hidden" }, { text: "result" }] }, finishReason: "STOP" }],
  });
  assert.deepEqual(await read(gem, "gemini"), { done: "completed", output: ["result"] });
});

test("a closed market gives a notice before the preview sends a request", () => {
  const noop = () => {};
  const pane = createElement(TrialPane, {
    m: { model: "m", supplier: "codex", coefficientPpm: 100000, price: null, available: 0, busy: 0,
      requests: 0, successes: 0, sampleMinutes: 0, availableMinutes: 0, busyMinutes: 0 },
    open: false, user: "buyer", low: false, prompt: "hi", setPrompt: noop, intent: "",
    remember: noop, recovery: null, onBusy: noop, onSettled: noop,
  });
  const html = renderToStaticMarkup(createElement(LocaleProvider, { children: pane })).replaceAll("&#x27;", "'");
  assert.ok(html.includes(messages.en["market.token.closedNotice"]));
  assert.doesNotMatch(html, /weren't charged/);
});

test("a pause is never described as missing sellers or a cooldown", () => {
  const zh = (text: string) => text;
  const en = (_: string, text: string) => text;
  assert.equal(unavailableText(zh, "m", "market_closed", 7), "Token 市场暂停接单，请联系站长。这次没有收费，恢复后 Key 照常可用。");
  assert.equal(unavailableText(en, "m", "market_closed"), messages.en["market.token.closed"]);
  assert.equal(unavailableText(zh, "m", "token_market_buyer_paused"), messages["zh-CN"]["market.token.buyerPaused"]);
  assert.equal(unavailableText(en, "m", "token_market_buyer_paused"), "The site owner has paused your paid Token Market requests. Contact them. You weren't charged.");
});
