import assert from "node:assert/strict";
import test from "node:test";
import { apiOf, firstApi, marketSearchText, marketToolsFor, pasteSteps, policyModels, setupSteps, toolOf, toolsFor } from "./setup";

const target = { baseUrl: "https://token.example.org", model: "m-1", key: "tm_live_x", api: "messages" as const };

test("Token Market keeps Claude Code and Codex visible and only shows Gemini CLI where supported", () => {
  const tools = ["claude", "codex", "opencode", "curl", "other"];
  assert.deepEqual(marketToolsFor(["chat"]), tools);
  assert.deepEqual(marketToolsFor(["responses"]), tools);
  assert.deepEqual(marketToolsFor(["messages"]), tools);
  assert.deepEqual(marketToolsFor(["messages", "responses", "gemini"]), ["claude", "codex", "gemini", "opencode", "curl", "other"]);
});

test("only offers the tools these APIs can serve", () => {
  assert.deepEqual(toolsFor(["chat"]), ["opencode", "curl", "other"]);
  assert.deepEqual(toolsFor(["gemini", "responses"]), ["codex", "gemini", "opencode", "curl", "other"]);
  assert.equal(toolOf("messages"), "claude");
  assert.equal(toolOf("chat"), "curl");
  assert.equal(apiOf("codex"), "responses");
  assert.equal(apiOf("curl"), undefined);
});

test("starts with an API that has supply, the model's own one if possible", () => {
  const apis = ["responses", "messages", "gemini"] as const;
  const first = (model: string, ...ready: string[]) => firstApi(model, [...apis], (id) => ready.includes(id));
  assert.equal(first("claude-opus-5-6", "responses", "messages"), "messages");
  assert.equal(first("claude-opus-5-6", "responses"), "responses");
  assert.equal(first("gemini-3.1-pro-preview", "gemini"), "gemini");
  assert.equal(first("gpt-6.3-astra", "messages"), "messages");
  // Nothing has supply: still show the model's own API.
  assert.equal(first("claude-opus-5-6"), "messages");
  assert.equal(
    firstApi("claude-opus-5-6", ["chat"], () => false),
    "chat",
  );
});

test("every setup carries the key exactly once, where the tool reads it", () => {
  for (const tool of ["claude", "codex", "gemini", "opencode", "curl"] as const) {
    const all = setupSteps(tool, target).map((s) => s.code);
    assert.equal(all.join("\n").split(target.key).length, 2, tool);
  }
  // The config file is often committed or shared, so the key stays out of it.
  const [config, shell] = setupSteps("codex", target);
  assert.ok(!config.code.includes(target.key));
  assert.match(config.code, /base_url = "https:\/\/token\.example\.org\/v1"/);
  assert.match(shell.code, /^export TOKEN_MARKET_KEY='tm_live_x'\ncodex$/);
  // These clients add the version themselves.
  assert.match(setupSteps("claude", target)[0].code, /ANTHROPIC_BASE_URL='https:\/\/token\.example\.org'\n/);
  assert.match(setupSteps("gemini", target)[0].code, /GOOGLE_GEMINI_BASE_URL='https:\/\/token\.example\.org'\n/);
});

test("quotes for the shell", () => {
  const [{ code }] = setupSteps("curl", { ...target, model: "it's" });
  assert.match(code, /^curl -N 'https:\/\/token\.example\.org\/v1\/messages' \\\n/);
  assert.match(code, /"model":"it'\\''s"/);
});

const share = { ...target, share: true, key: "account-fixture-key-only" };

test("Share tabs and native steps follow the app, a missing list leaves the CLI in charge", () => {
  for (const tool of ["claude", "codex", "gemini"] as const) {
    const api = apiOf(tool)!;
    assert.deepEqual(toolsFor([api]), [tool, "opencode", "curl", "other"]);
    assert.deepEqual(toolsFor([api], false), [tool, "other"]);
    const fixed = setupSteps(tool, { ...share, api }).map((s) => s.code).join("\n");
    assert.ok(fixed.includes(share.model));
    assert.ok(fixed.includes(share.key));
    const open = { ...share, api, model: "", sampleModel: "probe-model" };
    const native = setupSteps(tool, open).map((s) => s.code).join("\n");
    assert.doesNotMatch(native, /<MODEL>|probe-model|^model =|ANTHROPIC_\w*MODEL|gemini -m/m);
    assert.ok(native.endsWith(tool));
    const [curl] = setupSteps("curl", open);
    assert.match(curl.code, /probe-model/);
    assert.doesNotMatch(curl.code, /<MODEL>/);
    assert.deepEqual(setupSteps("curl", { ...open, sampleModel: null }), []);
  }
  assert.deepEqual(policyModels({ mode: "single", upstreamModel: "fixed" }), ["fixed"]);
  assert.deepEqual(policyModels({ mode: "passthrough", requestFilter: { mode: "allowlist", models: ["b", "a"] } }), ["b", "a"]);
  assert.deepEqual(policyModels({ mode: "passthrough", requestFilter: { mode: "denylist", models: ["x"] } }), []);
  assert.deepEqual(policyModels(undefined), []);
});

test("Share Codex keeps the catalog and provider, with the model above the table", () => {
  const [config, shell] = setupSteps("codex", { ...share, model: 'm"1' });
  assert.ok(config.code.startsWith('model = "m\\"1"\nmodel_provider = "tokenswitch"\nweb_search = "disabled"\n'));
  assert.ok(config.code.includes('[model_providers.tokenswitch]'));
  for (const powershell of [true, false]) {
    const [enabled] = setupSteps("codex", { ...share, allowWebSearch: true, powershell });
    assert.doesNotMatch(enabled.code, /web_search/);
    assert.match(enabled.code, /model_providers.tokenswitch/);
  }
  assert.ok(config.code.includes('model_catalog_url = "https://token.example.org/v1/models"'));
  assert.ok(config.code.includes('env_key = "TOKENSWITCH_API_KEY"'));
  assert.doesNotMatch(config.code, /http_headers|account-fixture/);
  assert.equal(shell.code, "export TOKENSWITCH_API_KEY='" + share.key + "'\ncodex");
});

test("PowerShell quotes literal values in both markets. curl is always POSIX", () => {
  for (const plan of [share, target]) {
    const input = { ...plan, model: "it's", key: "don't $expand", powershell: true };
    assert.match(setupSteps("claude", input)[0].code, /\$env:ANTHROPIC_MODEL = 'it''s'/);
    assert.match(setupSteps("codex", input)[1].code, / = 'don''t \$expand'\ncodex$/);
    assert.match(setupSteps("gemini", input)[0].code, /gemini -m 'it''s'$/);
    assert.deepEqual(setupSteps("curl", input), setupSteps("curl", { ...input, powershell: false }));
  }
});

test("Share curl uses standard endpoints and the selected model before the sample", () => {
  for (const [api, path] of [
    ["messages", "/v1/messages"], ["responses", "/v1/responses"], ["gemini", "/v1beta/models/m-1:streamGenerateContent?alt=sse"],
  ] as const) {
    const [{ code }] = setupSteps("curl", { ...share, api, sampleModel: "unused" });
    assert.ok(code.startsWith("curl -N '" + share.baseUrl + path + "'"));
    assert.ok(code.includes(api === "gemini" ? "x-goog-api-key: " + share.key : "Authorization: Bearer " + share.key));
    assert.ok(code.includes(share.model));
    assert.doesNotMatch(code, /unused|<MODEL>|x-tokenswitch|[?&]agent=/i);
  }
});

test("commands show only a mask and copy the full key, or a placeholder on a legacy account", () => {
  const placeholder = "<你的 API Key>";
  for (const tool of ["claude", "codex", "gemini", "opencode", "curl"] as const) {
    for (const key of [share.key, "short"]) {
      const steps = pasteSteps(tool, { ...share, key }, placeholder);
      const shown = steps.map((s) => s.masked ?? s.code).join("\n");
      assert.ok(!shown.includes(key));
      assert.match(shown, /••••/);
      assert.equal(steps.map((s) => s.code).join("\n").split(key).length, 2);
      assert.doesNotMatch(shown, /<MODEL>/);
    }
    assert.ok(pasteSteps(tool, { ...share, key: "" }, placeholder).some((s) => s.code.includes(placeholder)));
  }
});

test("Token Market explains search refusals and local tools in both languages", () => {
  const zh = marketSearchText((text) => text);
  const en = marketSearchText((_, text) => text);
  assert.match(zh.notice, /Key 没有开启联网搜索/);
  assert.match(en.notice, /Web search is off/);
  assert.match(zh.details, /只为搜索的请求会被拒绝，不收费。其他请求照常执行/);
  assert.match(en.details, /search-only requests are declined at no charge/);
  for (const powershell of [true, false]) {
    const code = (allowWebSearch: boolean) => setupSteps("codex", { ...target, allowWebSearch, powershell })[0].code;
    assert.match(code(false), /web_search = "disabled"/);
    assert.doesNotMatch(code(true), /web_search/);
  }
});

test("Token Market commands disable Codex web search above the provider table", () => {
  const code = (tool: "claude" | "codex" | "gemini" | "curl") => setupSteps(tool, target).map((s) => s.code);
  assert.deepEqual(code("claude"), [
    "export ANTHROPIC_BASE_URL='https://token.example.org'\nexport ANTHROPIC_AUTH_TOKEN='tm_live_x'\nexport ANTHROPIC_MODEL='m-1'\nexport ANTHROPIC_DEFAULT_HAIKU_MODEL='m-1'\nclaude",
  ]);
  assert.deepEqual(code("codex"), [
    'model = "m-1"\nmodel_provider = "tokenswitch"\nweb_search = "disabled"\n\n[model_providers.tokenswitch]\nname = "TokenSwitch"\nbase_url = "https://token.example.org/v1"\nmodel_catalog_url = "https://token.example.org/v1/models"\nwire_api = "responses"\nenv_key = "TOKEN_MARKET_KEY"',
    "export TOKEN_MARKET_KEY='tm_live_x'\ncodex",
  ]);
  assert.deepEqual(code("gemini"), [
    "export GOOGLE_GEMINI_BASE_URL='https://token.example.org'\nexport GEMINI_API_KEY='tm_live_x'\ngemini -m 'm-1'",
  ]);
  assert.deepEqual(code("curl"), [[
    "curl -N 'https://token.example.org/v1/messages'",
    "  -H 'Authorization: Bearer tm_live_x'",
    "  -H 'Content-Type: application/json'",
    `  -d '{"model":"m-1","max_tokens":1024,"messages":[{"role":"user","content":"Hello"}],"stream":true}'`,
  ].join(" \\\n")]);
});

test("only negotiated Codex Share examples opt into WebSocket", () => {
  const opts = { ...target, api: "responses" as const, responsesWebsocket: true };
  const [config] = setupSteps("codex", { ...opts, share: true });
  assert.match(config.code, /\[model_providers\.[^\]]+\][\s\S]*wire_api = "responses"\nsupports_websockets = true/);
  for (const other of [opts, { ...opts, share: true, responsesWebsocket: false }]) {
    assert.doesNotMatch(setupSteps("codex", other)[0].code, /supports_websockets/);
  }
  assert.ok(!setupSteps("claude", { ...opts, share: true }).some(row => row.code.includes("supports_websockets")));
});

test("OpenCode only writes a limit for a known window and respects the output cap", () => {
  for (const setup of [share, target]) {
    for (const [limits, expected] of [
      [{}, {}],
      [{ maxOutput: 2048 }, {}],
      [{ contextWindow: 8192 }, { limit: { context: 8192, output: 8192 } }],
      [{ contextWindow: 128000 }, { limit: { context: 128000, output: 32000 } }],
      [{ contextWindow: 128000, maxOutput: 65536 }, { limit: { context: 128000, output: 65536 } }],
    ] as const) {
      const [config] = setupSteps("opencode", { ...setup, limits });
      const provider = JSON.parse(config.code).provider.tokenswitch;
      assert.deepEqual(provider.models[setup.model], expected);
      assert.equal(provider.options.baseURL, setup.baseUrl + "/v1");
      assert.ok(!config.code.includes(setup.key));
    }
  }
});
