import assert from "node:assert/strict";
import test from "node:test";
import { appImportLink, importTarget, type AppImportOptions } from "./app-import";

const home = "https://example.test";
const baseUrl = "https://token.example.test";
const token: AppImportOptions = { source: "token", baseUrl, apiKey: "tm_live_example", tool: "claude", model: "" };
const share: AppImportOptions = {
  ...token, source: { shareName: "上海" }, baseUrl: "https://sh.example.test/v1/", apiKey: "ccrt_example",
};

function provider(options: AppImportOptions, locale: "zh-CN" | "en" = "zh-CN") {
  const url = new URL(appImportLink(options, home, locale)!);
  assert.equal(url.protocol, ["cc", "switch:"].join(""));
  assert.equal(url.host, "v1");
  assert.equal(url.pathname, "/import");
  const params = url.searchParams;
  assert.equal(params.get("resource"), "provider");
  assert.equal(params.get("homepage"), home);
  assert.equal(params.get("app"), options.tool);
  assert.equal(params.get("apiKey"), options.apiKey);
  for (const key of ["enabled", "icon", "iconUrl"]) assert.ok(!params.has(key));
  if (options.source !== "token") {
    for (const key of ["usageScript", "usageEnabled", "usageAutoInterval"]) assert.ok(!params.has(key));
  }
  return params;
}

test("Claude imports only the selected model and fills all aliases for non-native models", () => {
  const open = provider({ ...share, sampleModel: "example-only" });
  assert.equal(open.get("name"), "TokenSwitch · 上海");
  assert.equal(open.get("apiFormat"), "anthropic");
  assert.equal(open.get("endpoint"), "https://sh.example.test");
  const native = provider({ ...token, model: "Claude-Opus" });
  const other = provider({ ...token, model: "other-model" });
  for (const key of ["model", "haikuModel", "sonnetModel", "opusModel", "fableModel"]) {
    assert.ok(!open.has(key));
    assert.equal(native.get(key), ["model", "haikuModel"].includes(key) ? "Claude-Opus" : null);
    assert.equal(other.get(key), "other-model");
  }
});

test("Codex uses one /v1 and the manual provider settings without env_key or a secret in TOML", () => {
  const codex = { ...share, tool: "codex" as const, responsesWebsocket: true, sampleModel: "sample" };
  const p = provider(codex);
  assert.equal(p.get("endpoint"), "https://sh.example.test/v1");
  assert.equal(p.get("apiFormat"), "openai_responses");
  assert.equal(p.get("model"), "sample");
  assert.equal(p.get("configFormat"), "toml");
  const config = (params: URLSearchParams) => Buffer.from(params.get("config")!, "base64").toString("utf8");
  const toml = config(p);
  assert.match(toml, /web_search = "disabled"/);
  assert.ok(toml.includes('model_catalog_url = "https://sh.example.test/v1/models"'));
  assert.match(toml, /supports_websockets = true/);
  assert.doesNotMatch(toml, /env_key|ccrt_example/);
  const enabled = provider({ ...codex, model: "chosen", allowWebSearch: true });
  assert.equal(enabled.get("model"), "chosen");
  assert.doesNotMatch(config(enabled), /web_search/);
  const market = provider({ ...token, tool: "codex", model: "模型" });
  assert.equal(market.get("endpoint"), baseUrl + "/v1");
  assert.match(config(market), /model = "模型"\nmodel_provider = "tokenswitch"\nweb_search = "disabled"/);
  assert.doesNotMatch(config(market), /env_key|tm_live_example|supports_websockets/);
  assert.ok(config(market).includes('model_catalog_url = "https://token.example.test/v1/models"'));
});

test("OpenCode imports one provider with the same limits for every source", () => {
  for (const options of [share, token, { ...share, source: "gateway" as const }]) {
    const p = provider({ ...options, tool: "opencode", model: "org/m", api: "responses", limits: { contextWindow: 128000 } });
    assert.equal(p.get("configFormat"), "json");
    const config = JSON.parse(Buffer.from(p.get("config")!, "base64").toString("utf8"));
    assert.deepEqual(config.models["org/m"].limit, { context: 128000, output: 32000 });
    assert.equal(config.options.baseURL, p.get("endpoint"));
    assert.ok(!JSON.stringify(config).includes(options.apiKey));
  }
});

test("Gemini uses an unversioned endpoint, and gateway names follow the UI language", () => {
  const gateway: AppImportOptions = { ...share, tool: "gemini", source: "gateway", baseUrl: home + "/v1beta/", sampleModel: "sample" };
  const p = provider(gateway);
  assert.equal(p.get("name"), "TokenSwitch 网关");
  assert.equal(p.get("endpoint"), home);
  assert.equal(p.get("apiFormat"), "gemini_native");
  assert.ok(!p.has("model"));
  const en = provider({ ...gateway, model: "gemini-pro" }, "en");
  assert.equal(en.get("name"), "TokenSwitch Gateway");
  assert.equal(en.get("model"), "gemini-pro");
  assert.equal(provider({ ...gateway, tool: "codex" }).get("model"), "sample");
});

test("only Token Market imports a working balance query for either endpoint form", () => {
  for (const tool of ["claude", "codex", "gemini"] as const) {
    const p = provider({ ...token, tool, model: "m" });
    assert.equal(p.get("name"), "TokenSwitch");
    assert.equal(p.get("usageEnabled"), "true");
    assert.equal(p.get("usageAutoInterval"), "30");
    const script = Buffer.from(p.get("usageScript")!, "base64").toString("utf8");
    assert.ok(!script.includes(token.apiKey));
    const { request, extractor } = new Function("return " + script)();
    assert.deepEqual(request, { url: "{{baseUrl}}/usage", method: "GET", headers: { Authorization: "Bearer {{apiKey}}" } });
    assert.equal(request.url.replace("{{baseUrl}}", p.get("endpoint")!), baseUrl + (tool === "codex" ? "/v1/usage" : "/usage"));
    const balance = { isValid: true, remaining: 2.999998, unit: "USD", planName: "TokenSwitch" };
    assert.deepEqual(extractor({ ...balance, quota: { limit: 4 } }), balance);
    for (const error of [null, {}, { ...balance, remaining: "2" }, { ...balance, isValid: false, remaining: 0 }]) {
      assert.equal(extractor(error).isValid, false);
    }
  }
});

// The standard Base64 branch of cherry-main.ts and the legacy parser in cherry-v1.9.0.ts.
function cherryMain(url: URL) {
  const params = new URLSearchParams(url.search.replaceAll("+", "%2B"));
  const data = params.get("data")!;
  assert.equal(params.get("encoding"), "base64");
  assert.doesNotMatch(data, /[-_]/);
  return JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(Buffer.from(data, "base64")));
}

function cherryLegacy(url: URL) {
  const params = new URLSearchParams(url.search.replaceAll("+", "_").replaceAll("/", "-"));
  const data = params.get("data")!.replaceAll("_", "+").replaceAll("-", "/");
  return JSON.parse(Buffer.from(data, "base64").toString("utf8").replaceAll("'", '"').replaceAll("(", "").replaceAll(")", ""));
}

test("both Cherry releases recover UTF-8 names, the key and the best supported protocol", () => {
  const options: AppImportOptions = { ...share, source: { shareName: "上'海\"(云)" }, tool: "other", apiKey: "sk-~~~???+/=&" };
  const apis = ["gemini", "messages", "responses", "chat"] as const;
  for (const [index, type] of ["gemini", "anthropic", "openai-response", "openai"].entries()) {
    const url = new URL(appImportLink({ ...options, apis: apis.slice(0, index + 1) }, home, "zh-CN")!);
    assert.ok(url.href.startsWith("cherrystudio://providers/api-keys?v=1&encoding=base64&data="));
    assert.ok(url.search.includes("%2B") && url.search.includes("%2F"));
    const expected = { id: "tokenswitch-sh.example.test", name: "TokenSwitch · 上海云", baseUrl: "https://sh.example.test", apiKey: options.apiKey, type };
    assert.deepEqual(cherryMain(url), expected);
    assert.deepEqual(cherryLegacy(url), expected);
  }
  const id = (baseUrl: string) => cherryMain(new URL(appImportLink({ ...options, apis, baseUrl }, home, "en")!)).id;
  assert.equal(id(share.baseUrl), id("https://sh.example.test"));
  assert.notEqual(id(share.baseUrl), id("https://sh.other.test"));
  assert.notEqual(id(share.baseUrl), id("https://other.example.test"));
});

test("no import for missing or masked keys, curl, Codex without a model, or Cherry without a protocol", () => {
  const unavailable: AppImportOptions[] = [
    { ...token, tool: "curl" }, { ...share, tool: "codex" }, { ...token, tool: "other", apis: [] },
  ];
  for (const tool of ["claude", "codex", "gemini", "other"] as const) {
    for (const apiKey of ["", "  ", "tm_live_••••suffix", "<YOUR_API_KEY>"]) {
      unavailable.push({ ...token, tool, model: "m", apis: ["chat"], apiKey });
    }
  }
  for (const options of unavailable) {
    assert.equal(importTarget(options), undefined);
    assert.equal(appImportLink(options, home, "en"), undefined);
  }
});
