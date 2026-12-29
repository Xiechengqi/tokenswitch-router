import assert from "node:assert/strict";
import test from "node:test";
import {
  agentAccessSnippets,
  agentEntryBase,
  codexAccessConfig,
  AGY_OPENAI_GATEWAY_BASE_SUFFIX,
} from "./agent-access";
import { AGENT_KEYS } from "./model-routing";

const entry = "https://api.example.test";
const byId = (agent: Parameters<typeof agentAccessSnippets>[0]) =>
  new Map(agentAccessSnippets(agent, entry).map(snippet => [snippet.id, snippet]));

test("the entry base drops trailing slashes and an empty entry gives no snippets", () => {
  assert.equal(agentEntryBase(" https://api.example.test/// "), entry);
  for (const agent of AGENT_KEYS) assert.deepEqual(agentAccessSnippets(agent, "  "), []);
  const trailing = agentAccessSnippets("codex", `${entry}/`);
  assert.equal(trailing[0].baseUrl, `${entry}/v1`);
});

test("every Agent has snippets, ids are unique and the code carries its base URL", () => {
  for (const agent of AGENT_KEYS) {
    const snippets = agentAccessSnippets(agent, entry);
    assert.ok(snippets.length, agent);
    assert.equal(new Set(snippets.map(snippet => snippet.id)).size, snippets.length, agent);
    for (const snippet of snippets) {
      assert.ok(snippet.code.includes(snippet.baseUrl), snippet.id);
      assert.equal(snippet.baseUrl, snippet.versionSegment === "none" ? entry : `${entry}/${snippet.versionSegment}`);
      assert.doesNotMatch(snippet.code, /x-tokenswitch-agent|\/agent\//i);
      if (snippet.versionSegment === "none") assert.doesNotMatch(snippet.baseUrl, /\/v1(beta)?$/, snippet.id);
    }
  }
});

test("Claude Code, agy and pi's Anthropic API must not add /v1", () => {
  const claude = byId("claude-code");
  assert.equal(claude.get("claude-code:ANTHROPIC_BASE_URL")?.baseUrl, `${entry}`);
  assert.ok(claude.get("claude-code:ANTHROPIC_BASE_URL")?.notes.includes("noVersion"));

  const pi = byId("pi").get("pi:anthropic-messages");
  assert.equal(pi?.baseUrl, `${entry}`);
  assert.deepEqual(pi?.notes, ["noVersionPi"]);

  const agy = agentAccessSnippets("agy", entry);
  assert.equal(agy.find(snippet => snippet.variant === "GEMINI_API_KEY")?.baseUrl, `${entry}`);
  assert.equal(agy.find(snippet => snippet.variant === "gateway genai")?.baseUrl, `${entry}`);
});

test("the agy OpenAI gateway base is the entry plus the shared suffix", () => {
  assert.equal(AGY_OPENAI_GATEWAY_BASE_SUFFIX, "");
  const openai = agentAccessSnippets("agy", entry).find(snippet => snippet.variant === "gateway openai");
  assert.equal(openai?.baseUrl, `${entry}${AGY_OPENAI_GATEWAY_BASE_SUFFIX}`);
  assert.equal(openai?.baseUrl, `${entry}`);
  assert.match(openai?.code || "", /AGY_LLM_GATEWAY_WIRE_PROTOCOL="openai"/);
});

test("OpenAI-style clients keep /v1 and Google clients use /v1beta", () => {
  assert.equal(byId("codex").get("codex:responses")?.baseUrl, `${entry}/v1`);
  assert.equal(byId("grok").get("grok:responses")?.baseUrl, `${entry}/v1`);
  assert.equal(byId("grok").get("grok:messages")?.baseUrl, `${entry}/v1`);
  const opencode = byId("opencode");
  assert.equal(opencode.get("opencode:@ai-sdk/anthropic")?.baseUrl, `${entry}/v1`);
  assert.equal(opencode.get("opencode:@ai-sdk/openai")?.baseUrl, `${entry}/v1`);
  assert.equal(opencode.get("opencode:@ai-sdk/google")?.baseUrl, `${entry}/v1beta`);
  const pi = byId("pi");
  assert.equal(pi.get("pi:openai-responses")?.baseUrl, `${entry}/v1`);
  assert.equal(pi.get("pi:openai-completions")?.baseUrl, `${entry}/v1`);
  assert.equal(pi.get("pi:google-generative-ai")?.baseUrl, `${entry}/v1beta`);
  assert.ok(pi.get("pi:google-generative-ai")?.notes.includes("v1beta"));
});

test("Codex uses the inference path and origin for model discovery", () => {
  assert.doesNotMatch(agentAccessSnippets("codex", entry, true)[0].code, /web_search/);
  const withSearch = codexAccessConfig("https://share.example.test/v1", true, true);
  assert.doesNotMatch(withSearch, /web_search/);
  assert.match(withSearch, /supports_websockets = true/);
  const direct = codexAccessConfig("https://share.example.test/v1");
  assert.ok(direct.includes('model_catalog_url = "https://share.example.test/v1/models"'));
  assert.doesNotMatch(direct, /<MODEL>|http_headers/);
  for (const snippet of agentAccessSnippets("codex", entry)) {
    assert.ok(snippet.code.includes('web_search = "disabled"'));
    assert.ok(snippet.code.includes(`model_catalog_url = "${snippet.baseUrl}/models"`));
  }
});

test("Buddy clients use the same OpenAI Chat gateway bases", () => {
  const [code] = agentAccessSnippets("codebuddy", entry);
  const [work] = agentAccessSnippets("workbuddy", entry);
  assert.equal(code.baseUrl, entry + "/v1");
  assert.match(code.code, /CODEBUDDY_API_KEY="<YOUR_API_KEY>"/);
  assert.match(code.code, /CODEBUDDY_MODEL="<MODEL>"/);
  assert.equal(work.code, entry + "/v1");
  assert.deepEqual([code.protocol, work.protocol], ["codex", "codex"]);
});

test("FreeHand uses its gateway config with a /v1 base", () => {
  const [freehand] = agentAccessSnippets("freehand", entry);
  assert.equal(freehand.baseUrl, entry + "/v1");
  assert.equal(freehand.protocol, "codex");
  assert.deepEqual(freehand.notes, ["freehandGateway"]);
  assert.deepEqual(JSON.parse(freehand.code), {
    gateway: { api_base: entry + "/v1", api_key_env: "TOKENSWITCH_API_KEY" },
    model: "<MODEL>",
  });
});
