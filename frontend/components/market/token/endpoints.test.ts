import assert from "node:assert/strict";
import test from "node:test";
import { designationId, offersByApi, samplePath, sampleRequest, serves } from "./endpoints";
import type { Api, Model } from "./common";
test("market cards never add up pools shared by APIs or mix quotes", () => {
  const row = (api: Api, supplier: string, available: number) =>
    ({ model: "m", api, supplier, available, quote: api, price: {} }) as Model;
  const rows = [row("responses", "a", 0), row("chat", "a", 2), row("messages", "a", 2), row("responses", "b", 3)];
  const all = offersByApi(rows, "");
  assert.equal(all.length, 2);
  assert.equal(all[0].available, 2);
  assert.equal(all[0].quote, "chat");
  assert.equal(all[0].endpoints.length, 3);
  assert.equal(offersByApi(rows, "messages").length, 1);
  assert.equal(offersByApi(rows, "responses")[0].available, 0);
  assert.equal(offersByApi(rows, "responses")[0].quote, "responses");
  assert.equal(offersByApi(rows, "gemini").length, 0);
});
test("examples pair buyer paths with the right body and model location", () => {
  for (const [api, path, field] of [
    ["responses", "/v1/responses", "input"],
    ["chat", "/v1/chat/completions", "messages"],
    ["messages", "/v1/messages", "messages"],
    ["gemini", "/v1beta/models/m:streamGenerateContent?alt=sse", "contents"],
  ] as const) {
    assert.equal(samplePath(api, "m"), path);
    const body = sampleRequest(api, "m", "hi");
    assert.ok(field in body);
    assert.equal("model" in body, api !== "gemini");
  }
});

test("owner lookup accepts only exact local Share card links or IDs", () => {
  const origin = "https://market.test";
  const link = origin + "/?focusKind=share&focusId=share-abc";
  assert.equal(designationId(" share-abc ", origin), "share-abc");
  assert.equal(designationId(link, origin), "share-abc");
  for (const input of [
    ".",
    "..",
    "a/b",
    "a?b",
    link.replace("market", "other"),
    link.replace("share&", "client&"),
    link + "&focusId=other",
    link + "#a",
    link.replace("share-abc", "a%2Fb"),
    link.replace("/?", "/elsewhere?"),
  ]) {
    assert.equal(designationId(input, origin), undefined);
  }
});
test("a fixed Share serves one model and a passthrough one follows its filter", () => {
  const fixed = { mode: "single", upstreamModel: "a" } as const;
  assert.equal(serves(fixed, "a"), true);
  assert.equal(serves(fixed, "b"), false);
  assert.equal(serves({ mode: "passthrough" }, "b"), true);
  assert.equal(serves(undefined, "a"), false);
  for (const mode of ["allowlist", "denylist"] as const) {
    const pass = { mode: "passthrough" as const, requestFilter: { mode, models: ["a"] } };
    assert.equal(serves(pass, "a"), mode === "allowlist");
    assert.equal(serves(pass, "b"), mode === "denylist");
  }
});
