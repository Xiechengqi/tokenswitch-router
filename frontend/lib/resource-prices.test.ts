import assert from "node:assert/strict";
import test from "node:test";
import { publicImageTemplate, codexImageTemplate, imageSurfaces, parseResourceRate, resourceRateInput, RESOURCE_UNITS } from "./resource-prices";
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
