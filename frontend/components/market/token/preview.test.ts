import assert from "node:assert/strict";
import test from "node:test";
import { readPreview } from "./preview";

async function read(raw: string) {
  const bytes = new TextEncoder().encode(raw);
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      for (const b of bytes) controller.enqueue(Uint8Array.of(b));
      controller.close();
    },
  });
  const output: string[] = [];
  return { done: await readPreview(stream, (s) => output.push(s)), output };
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
