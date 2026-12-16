import assert from "node:assert/strict";
import test from "node:test";
import { buildShareProbeCurl, codexImageTestModelLabel, shellQuote } from "@/lib/share-model-probe";
import type { ProviderModelProbe } from "@/lib/types";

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
