import assert from "node:assert/strict";
import test from "node:test";
import { buildShareProbeCurl, codexImageTestModelLabel, shellQuote, zenTestChoices } from "@/lib/share-model-probe";
import { addImageTest, imageTestResult } from "@/lib/share-image-test";
import type { ProviderModelProbe, ShareConnectionTestResponse } from "@/lib/types";

function probe(overrides: Partial<ProviderModelProbe> = {}): ProviderModelProbe {
  return {
    apiType: "openai",
    requestedModel: "vendor/model@low",
    wireModel: "vendor/model",
    method: "POST",
    path: "/v1/provider-test",
    body: { model: "vendor/model", input: "owner's probe" },
    stream: true,
    responseMode: "responses_sse",
    payloadRevision: 2,
    ...overrides,
  };
}

test("shellQuote protects apostrophes in structured probe values", () => {
  assert.equal(shellQuote("owner's token"), "'owner'\"'\"'s token'");
});

test("curl uses the authoritative probe path, body, model, and stream mode", () => {
  const command = buildShareProbeCurl(
    "https://share.router.example",
    probe(),
    "token-with-'quote",
  );

  assert.match(command, /https:\/\/share\.router\.example\/v1\/provider-test/);
  assert.match(command, /vendor\/model/);
  assert.match(command, /owner/);
  assert.match(command, /Accept: text\/event-stream/);
  assert.match(command, /curl -N -sS/);
  assert.ok(!command.includes("undefined"));
});

test("JSON probes omit streaming curl flags", () => {
  const command = buildShareProbeCurl(
    "https://share.router.example",
    probe({ stream: false, responseMode: "json" }),
    "",
  );

  assert.ok(!command.includes("curl -N"));
  assert.ok(!command.includes("Accept: text/event-stream"));
  assert.match(command, /Bearer <your-api-token>/);
});

test("image test labels follow Router's image model, the bound driver and the chat probe", () => {
  const direct = { api: "images", chat: "auto", driver: "text/driver" } as const;
  const bridge = { ...direct, api: "images-bridge" } as const;
  for (const operation of ["codex_image_generation", "codex_image_edit"] as const) {
    assert.equal(codexImageTestModelLabel(operation, direct, "image/a"), "image/a");
    assert.equal(codexImageTestModelLabel(operation, bridge, "image/b"), "text/driver → image/b");
    assert.equal(codexImageTestModelLabel(operation, direct), undefined);
    assert.equal(codexImageTestModelLabel(operation, bridge), "text/driver");
  }
  for (const operation of ["codex_chat_image", "codex_chat_auto"] as const) {
    assert.equal(codexImageTestModelLabel(operation, bridge, "image/c", probe()), "vendor/model");
    assert.equal(codexImageTestModelLabel(operation, bridge, "image/c", probe(), "gpt-6.2-sol"), "gpt-6.2-sol");
  }
});

const imageTest: ShareConnectionTestResponse = {
  success: true,
  terminalEvent: "image.completed",
  imagePreview: "data:image/jpeg;base64,/9j/2Q==",
  durationMs: 50,
  error: null,
  request: { method: "POST", url: "/v1/images/generations", body: "private", headers: [] },
  response: {
    statusCode: 200, statusText: "OK", bodyText: "{}", bodyTruncated: false,
    headers: [["x-tokenswitch-request-id", "req_image_test_" + "a".repeat(32)]],
  },
};

test("image test previews require a verified image, a test ID and a bounded inline JPEG", () => {
  const read = (fields: Partial<ShareConnectionTestResponse>) => imageTestResult("s", { ...imageTest, ...fields }, 100);
  const result = read({})!;
  assert.equal(result.thumbnail, imageTest.imagePreview);
  assert.equal(result.delivery, "received");
  assert.equal(JSON.stringify(result).includes("private"), false);
  assert.equal(read({ response: { ...imageTest.response!, headers: [] } }), undefined);
  assert.equal(read({ response: { ...imageTest.response!, statusCode: 403 } }), undefined);
  assert.equal(read({ terminalEvent: undefined })?.thumbnail, undefined);
  const interrupted = read({ success: false, error: "Image response interrupted" });
  assert.equal(interrupted?.delivery, "interrupted");
  assert.equal(interrupted?.thumbnail, undefined);
  for (const imagePreview of ["https://example.org/test.jpg", "data:image/svg+xml;base64,abcd",
    "data:image/jpeg;base64," + "a".repeat(65540)]) {
    assert.equal(read({ imagePreview })?.thumbnail, undefined);
  }
});

test("image test history expires after ten minutes, isolates Shares and retains the last ten results", () => {
  const first = imageTestResult("first", imageTest, 0)!;
  const other = imageTestResult("other", imageTest, 1)!;
  assert.equal(first.expiresAt, 600_000);
  assert.deepEqual(addImageTest([first, other], other, 2), [other, first]);
  assert.deepEqual(addImageTest([first], other, first.expiresAt), [other]);
  const full = Array.from({ length: 10 }, (_, i) => ({ ...first, requestId: String(i) }));
  assert.deepEqual(addImageTest(full, other, 2), [other, ...full.slice(0, 9)]);
});

test("one-shot Zen choices bind the provider, app and exact Client curl payload", () => {
  const model = "selected-free";
  const p = probe({ requestedModel: model, wireModel: model, path: "/v1/responses",
    body: { model, stream: true, max_output_tokens: 256, input: [{ role: "user", content: "ping" }] } });
  const row = { id: "d".repeat(64), probe: p };
  const list = { providerId: "zen", choices: [row] };
  const [choice] = zenTestChoices(list, "zen", "codex");
  assert.equal(choice.probe, p);
  assert.ok(buildShareProbeCurl("https://example.org", choice.probe, "").includes(JSON.stringify(p.body)));
  assert.deepEqual(zenTestChoices(list, "different", "codex"), []);
  assert.deepEqual(zenTestChoices(list, "zen", "claude"), []);
  assert.deepEqual(zenTestChoices({ ...list, choices: [row, row] }, "zen", "codex"), []);
  assert.deepEqual(zenTestChoices({ ...list, choices: [{ ...row, id: "model" }] }, "zen", "codex"), []);
  const messages = { ...p, path: "/v1/messages", responseMode: "anthropic_sse" as const, apiType: "anthropic",
    body: { model, stream: true, max_tokens: 256, messages: [{ role: "user", content: "ping" }] } };
  assert.deepEqual(zenTestChoices({ ...list, choices: [{ ...row, probe: { ...messages, body: p.body } }] }, "zen", "claude"), []);
  assert.equal(zenTestChoices({ ...list, choices: [{ ...row, probe: messages }] }, "zen", "claude").length, 1);
});
