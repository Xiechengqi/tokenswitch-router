import assert from "node:assert/strict";
import test from "node:test";
import { codexDefaultsInput, parseCodexDefaults, codexStoreDigest, codexFileSearchTemplate, searchSurfaces, publicImageTemplate, codexImageTemplate, imageSurfaces, parseResourceRate, resourceRateInput, RESOURCE_UNITS } from "./resource-prices";
test("resource prices use exact native units, preserve zero and reject lost precision", () => {
  assert.equal(parseResourceRate("0.0125", RESOURCE_UNITS["image.output"]), "12500000000");
  assert.equal(parseResourceRate("0.05", RESOURCE_UNITS["video.output_millisecond"]), "50000000");
  assert.equal(parseResourceRate("2.50", RESOURCE_UNITS["audio.input_token"]), "2500000");
  assert.equal(resourceRateInput("2500000", 1000000n), "2.5");
  assert.equal(parseResourceRate("0", 1n), "0");
  for (const invalid of ["", "-1", "1e3", "NaN", "0.0000000000001", "9223372036854775808"]) assert.equal(parseResourceRate(invalid, 1n), undefined);
  assert.equal(parseResourceRate("0.000000000001", 1000n), undefined);
});

test("Codex image templates isolate direct and text prices, without replacing verified rows", () => {
  const prices = ["0.20","0.01","0.03","0.01","0.03"];
  const first = codexImageTemplate(imageSurfaces, "a, b a", prices, "c".repeat(64), [])!;
  assert.equal(first.rows.length, 35);
  assert.equal(first.rows.filter(r => r.model === "gpt-image-2").length, 5);
  assert.ok(first.rows.some(r => r.model === "a" && r.qualifier === "codex-v1/ws/gpt-image-2/reference/high/mask"));
  assert.deepEqual(codexImageTemplate(["images"], "", prices, "", first.rows), { rows: [], duplicates: 5 });
  assert.equal(codexImageTemplate(["http"], "a", ["0"], "", []), undefined);
  assert.equal(codexImageTemplate(["http"], "a", ["0.2"], "bad", []), undefined);
  assert.equal(codexImageTemplate(["ws"], "gpt-image-2", prices, "", []), undefined);
});

test("OpenAI public image prices are exact, opt-in and separate from subscriptions", () => {
  const prices = ["0.13", "0.17"];
  const first = publicImageTemplate(prices, [])!;
  assert.deepEqual(first.rows.map(r => [r.model, r.qualifier, r.usd, r.bindings]), [
    ["gpt-image-2.6-flare", "1024x1024/medium", "0.13", ""],
    ["gpt-image-2.6-sunburst", "1024x1024/medium", "0.17", ""],
  ]);
  assert.deepEqual(publicImageTemplate(prices, first.rows), { rows: [], duplicates: 2 });
  assert.equal(publicImageTemplate(["", "0.17"], [])?.rows.length, 1);
  assert.equal(publicImageTemplate(["0", "0.17"], []), undefined);
  assert.equal(publicImageTemplate(["0.01", "-1"], []), undefined);
});

test("Codex default prices round-trip exact positive amounts, even when opted out", () => {
  const settings = { enabled: false, imageOutput: "200000000000", imageReference: "100000000000", webSearch: "30000000000", fileSearch: "1" };
  const draft = codexDefaultsInput(settings);
  assert.deepEqual(draft, { enabled: false, imageOutput: "0.2", imageReference: "0.1", webSearch: "0.03", fileSearch: "0.000000000001" });
  assert.deepEqual(parseCodexDefaults(draft), settings);
  for (const invalid of ["", "0", "-1", "0.0000000000001", "9223372.036854775808"]) {
    assert.equal(parseCodexDefaults({ ...draft, webSearch: invalid }), undefined);
  }
});

test("file search only produces scoped rows for explicitly verified stores and transports", async () => {
  const digest = (await codexStoreDigest("vs_example"))!;
  assert.equal(digest, "0f18be7112d26ace5517e051e4cee80a4ed96d2d2768d5af64464686e419283e");
  for (const invalid of ["vs_", "vs_ ", "vs_awesome/path", "vs_" + "a".repeat(254), "not_a_store"]) {
    assert.equal(await codexStoreDigest(invalid), undefined);
  }
  const scope = "a".repeat(32), binding = "b".repeat(64), model = "gpt-6.2-sol";
  const template = codexFileSearchTemplate(searchSurfaces, model, scope, digest, binding, "0.01", [])!;
  assert.deepEqual(template.rows.map(r => r.qualifier), ["codex-v1/http/" + scope + "/" + digest, "codex-v1/ws/" + scope + "/" + digest]);
  assert.ok(template.rows.every(r => r.bindings === binding && r.model === model && r.dimension === "tool.file_search" && r.usd === "0.01"));
  assert.ok(!JSON.stringify(template).includes("vs_example"));
  assert.deepEqual(codexFileSearchTemplate(["ws"], model, scope, digest, binding, "0.02", template.rows), { rows: [], duplicates: 1 });
  for (const args of [["", digest, binding], [scope, "", binding], [scope, digest, ""], [scope, digest, "x".repeat(64)]]) {
    assert.equal(codexFileSearchTemplate(searchSurfaces, model, args[0], args[1], args[2], "0.01", []), undefined);
  }
  assert.equal(codexFileSearchTemplate([], model, scope, digest, binding, "0.01", []), undefined);
  assert.equal(codexFileSearchTemplate(searchSurfaces, model, scope, digest, binding, "0", []), undefined);
});
