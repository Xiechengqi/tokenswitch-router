import assert from "node:assert/strict";
import test from "node:test";
import { apiOf, firstApi, setupSteps, toolOf, toolsFor } from "./setup";

const target = { baseUrl: "https://token.example.org", model: "m-1", key: "tm_live_x", api: "messages" as const };

test("only offers the tools these APIs can serve", () => {
  assert.deepEqual(toolsFor(["chat"]), ["curl", "other"]);
  assert.deepEqual(toolsFor(["gemini", "responses"]), ["codex", "gemini", "curl", "other"]);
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
  for (const tool of ["claude", "codex", "gemini", "curl"] as const) {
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
