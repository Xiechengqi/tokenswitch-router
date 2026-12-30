import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { buildRateRow, deriveAliases } from "./derive-model-prices.mjs";

function quote(priceKey, input = "10", output = "20", cacheRead = "1") {
  return { priceKey, rates: [{ serviceTier: "standard", contextTier: "base", input, output, cacheRead }] };
}

function pick(...entries) {
  const aliases = deriveAliases(entries);
  assert.deepEqual(deriveAliases([...entries].reverse()), aliases);
  return aliases[0]?.priceKey;
}

test("positive origin beats a majority, but free and regional variants do not", () => {
  const majority = [quote("a/glm-5.3-flash"), quote("b/glm-5.3-flash")];
  const origin = "zai/glm-5.3-flash";
  assert.equal(pick(...majority, quote(origin, "15")), origin);
  assert.equal(pick(...majority, quote(origin, "0", "0", "0")), "a/glm-5.3-flash");
  assert.equal(pick(quote("tencent/ap-guangzhou/hunyuan"), quote("other/hunyuan")), "other/hunyuan");
  assert.equal(pick(quote("bedrock/us-gov-east-1/m")), undefined);
  assert.equal(pick(quote("m"), quote("provider/m")), undefined);
  assert.equal(pick(quote("openai/o3-mini"), quote("a/o3-mini")), "openai/o3-mini");
  assert.equal(pick(quote("gmi/hy4"), quote("tencent/hy4", "42")), "tencent/hy4");
  assert.equal(pick(...majority, quote("bigmodel/glm-5.3-flash", "2"), quote(origin, "15")), origin);
  assert.equal(pick(...majority, quote("bigmodel/glm-5.3-flash", "2")), "bigmodel/glm-5.3-flash");
  assert.equal(pick(quote("openai/other"), quote("a/other")), "a/other");
});

test("regional-only Bedrock aliases require matching tariffs and never displace a global price", () => {
  const model = "anthropic.claude-3-haiku-20240307-v1:0";
  const east = quote("bedrock/us-gov-east-1/" + model);
  const west = quote("bedrock/us-gov-west-1/" + model);
  assert.equal(pick(west, east), east.priceKey);
  assert.equal(pick(west, east, quote("other/" + model)), "other/" + model);
  west.rates[0].cacheWrite5m = "5";
  assert.equal(pick(west, east), undefined);
});

test("group by exact standard input, output and cache read, retaining the representative's other tiers", () => {
  const best = quote("together_ai/org/m");
  best.rates.unshift({ ...best.rates[0], contextTier: "long", input: "99" });
  assert.equal(pick(
    quote("azure_ai/m", "10", "20", "2"), quote("bedrock/m", "11"),
    quote("dashscope/m", "10", "21"), quote("a/m"), best,
  ), best.priceKey);
  assert.equal(pick(quote("z/m", "1", "2", "0"), quote("y/m", "1", "2", "0"), best), "y/m");
});

test("ties prefer cached then major then alphabetical, and zero prices rank last", () => {
  assert.equal(pick(quote("azure_ai/m", "1", "2", "0"), quote("z/m")), "z/m");
  assert.equal(pick(quote("a/m"), quote("tencent/m", "9"), quote("azure_ai/m", "8")), "azure_ai/m");
  assert.equal(pick(quote("b/m"), quote("a/m", "11")), "a/m");
  const zero = ["azure_ai/m", "a/m"].map((key) => quote(key, "0", "0", "0"));
  assert.equal(pick(...zero, quote("z/m")), "z/m");
  assert.equal(pick(...zero), "azure_ai/m");
});

const standard = {
  input_cost_per_token: 0.000001,
  output_cost_per_token: 0.000002,
  cache_read_input_token_cost: 0.0000001,
};
test("ultrafast never derives a row from standard or a partial tier price", () => {
  assert.equal(buildRateRow(standard, "_ultrafast", null), null);
  assert.equal(buildRateRow({ ...standard, input_cost_per_token_ultrafast: 0.00001 }, "_ultrafast", null), null);
  assert.equal(buildRateRow({ ...standard, input_cost_per_token_ultrafast: 0.00001, output_cost_per_token_ultrafast: 0.00002 }, "_ultrafast", null), null);
});
test("explicit ultrafast dimensions use exact decimal pricing and their own cache rates", () => {
  const built = buildRateRow({
    ...standard,
    input_cost_per_token_ultrafast: 0.00001,
    output_cost_per_token_ultrafast: 0.00002,
    cache_read_input_token_cost_ultrafast: 0.000001,
    cache_creation_input_token_cost_above_1hr: 0.0002,
  }, "_ultrafast", null);
  assert.equal(built.row.input, 10_000_000n);
  assert.equal(built.row.output, 20_000_000n);
  assert.equal(built.row.cacheRead, 1_000_000n);
  assert.equal(built.row.cacheWrite1h, null);
  assert.equal(built.tierExplicit, true);
});

test("normalized LiteLLM keys share one entry when their derived prices agree", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "router-price-keys-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const source = join(directory, "source.json");
  const output = join(directory, "prices.json");
  const script = fileURLToPath(new URL("./derive-model-prices.mjs", import.meta.url));
  const derive = (canonical) => {
    writeFileSync(source, JSON.stringify({ "provider/Model": standard, "provider/model": canonical }));
    return spawnSync(process.execPath, [script, "--source", source, "--out", output], { encoding: "utf8" });
  };

  const matching = derive({ ...standard, metadata: { note: "case alias" } });
  assert.equal(matching.status, 0, matching.stderr);
  const catalog = JSON.parse(readFileSync(output, "utf8"));
  assert.deepEqual(catalog.models.map((model) => model.priceKey), ["provider/model"]);
  assert.match(catalog.models[0].sourceNote, /entry `provider\/model`/);
  assert.deepEqual(catalog.aliases.map((alias) => alias.priceKey), ["provider/model"]);
  const offline = join(directory, "offline.json");
  const rebuilt = spawnSync(process.execPath, [script, "--from-catalog", output, "--out", offline], { encoding: "utf8" });
  assert.equal(rebuilt.status, 0, rebuilt.stderr);
  assert.equal(readFileSync(offline, "utf8"), readFileSync(output, "utf8"));

  const conflicting = derive({ ...standard, output_cost_per_token: 0.000003 });
  assert.equal(conflicting.status, 1);
  assert.match(conflicting.stderr, /conflicting LiteLLM prices for provider\/model/);
});
