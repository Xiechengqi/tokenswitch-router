import { strict as assert } from "node:assert";
import test from "node:test";
import { zenHistory, type ZenObservation, type ZenSnapshot } from "./zen-observations";
import { loadZenCliCatalog, zenClaudeCodeCommand, zenCodexCliCommand, ZenCliCatalogError } from "./zen-cli";

test("Zen Claude Code settings use the authenticated Share binding and server model limits", async (context) => {
  const fetch = context.mock.method(globalThis, "fetch", async (url: URL, options: RequestInit) => {
    assert.equal(url.origin, "https://zen.router.example.test");
    assert.equal(url.pathname, "/v1/models");
    assert.equal(url.searchParams.get("app"), "claude");
    assert.equal(url.searchParams.get("expectedShareId"), "share-1");
    assert.equal(url.searchParams.get("expectedProviderId"), "provider-1");
    assert.equal(new Headers(options.headers).get("authorization"), "Bearer synthetic-test-token");
    assert.equal(options.credentials, "omit");
    assert.equal(options.redirect, "error");
    return Response.json({
      source: "opencode_zen_live_model_catalog",
      claudeCode: { fixed: true, models: [{ id: "small-free", displayName: "Small", maxOutputTokens: 12000, effort: "low" }] },
    });
  });
  const signal = new AbortController().signal;
  await assert.rejects(loadZenCliCatalog("claude", "https://other.example.test", "router.example.test", "synthetic-test-token", "share-1", "provider-1", signal));
  assert.equal(fetch.mock.callCount(), 0);
  const catalog = await loadZenCliCatalog("claude", "https://zen.router.example.test", "router.example.test", "synthetic-test-token", "share-1", "provider-1", signal);
  assert.equal(catalog.fixed, true);
  const command = zenClaudeCodeCommand("https://zen.router.example.test", catalog.models[0], true);
  assert.match(command, /CLAUDE_CODE_MAX_OUTPUT_TOKENS=12000/);
  assert.match(command, /claude --model='small-free' --effort='low' -p /);
  assert.match(command, /TOKENSWITCH_API_KEY/);
  assert.doesNotMatch(command, /synthetic-test-token/);
});

test("Zen Codex settings select the actual Share model and an HTTP Responses provider", async (context) => {
  let calls = 0;
  context.mock.method(globalThis, "fetch", async (url: URL, options: RequestInit) => {
    assert.equal(url.origin, "https://zen.router.example.test");
    assert.equal(url.pathname, "/v1/models");
    assert.deepEqual(Object.fromEntries(url.searchParams), {
      app: "codex", expectedShareId: "share-1", expectedProviderId: "provider-1",
    });
    assert.equal(new Headers(options.headers).get("authorization"), "Bearer synthetic-test-token");
    assert.equal(new Headers(options.headers).has("anthropic-version"), false);
    assert.equal(options.credentials, "omit");
    assert.equal(options.redirect, "error");
    calls += 1;
    if (calls === 2) return new Response(null, { status: 409 });
    return Response.json({
      source: "opencode_zen_live_model_catalog",
      stale: calls === 3,
      codexCli: { fixed: true, models: [{ id: "hy4-flash-free", displayName: "HY4", effort: "high" }] },
    });
  });
  const signal = new AbortController().signal;
  const load = () => loadZenCliCatalog("codex", "https://zen.router.example.test", "router.example.test", "synthetic-test-token", "share-1", "provider-1", signal);
  const catalog = await load();
  assert.equal(catalog.fixed, true);
  const command = zenCodexCliCommand("https://zen.router.example.test", catalog.models[0], true);
  assert.match(command, /^codex exec .*--model 'hy4-flash-free'/);
  assert.match(command, /base_url="https:\/\/zen\.router\.example\.test\/v1"/);
  assert.ok(command.includes('model_catalog_url="https://zen.router.example.test/v1/models"'));
  assert.match(command, /wire_api="responses"/);
  assert.match(command, /supports_websockets=false/);
  assert.ok(command.includes("model_providers.tokenswitch_zen.stream_max_retries=0"));
  const interactive = zenCodexCliCommand("https://zen.router.example.test", catalog.models[0], false);
  assert.doesNotMatch(interactive, /stream_max_retries|request_max_retries/);
  assert.match(command, /model_reasoning_effort="high"/);
  assert.match(command, /model_reasoning_summary="auto"/);
  assert.match(command, /model_verbosity="medium"/);
  assert.match(command, /web_search="disabled"/);
  for (const verify of [true, false]) {
    assert.doesNotMatch(zenCodexCliCommand("https://zen.router.example.test", catalog.models[0], verify, true), /web_search/);
  }
  assert.match(command, /env_key="TOKENSWITCH_API_KEY"/);
  assert.doesNotMatch(command, /synthetic-test-token/);
  await assert.rejects(load(), (e: unknown) => e instanceof ZenCliCatalogError && e.reason === "bindingChanged");
  await assert.rejects(load(), (e: unknown) => e instanceof ZenCliCatalogError && e.reason === "stale");
});

test("Zen diagnostics retain separate failures and completions only for this model and time window", () => {
  const now = 1_800_000_000_000;
  const entry: ZenObservation = {
    atMs: now - 500, client: "opencode", version: "1.19.5", surface: "chat",
    operation: "request", outcome: "free_lane_gate", cause: null, modelCheck: "unknown",
    attempts: 1, upstreamStatus: 429, retryable: false, firstTokenMs: null, waitUntilMs: now + 3823000,
  };
  const snapshot: ZenSnapshot = {
    version: 1, model: "fixed-free", app: "codex", windowMs: 600_000,
    observations: [
      entry, { ...entry, atMs: now - 600_000 }, { ...entry, atMs: now + 60_001 },
      { ...entry, atMs: now - 1500, outcome: "completed", modelCheck: "matched", operation: "text",
        upstreamStatus: 200, firstTokenMs: 50, retryable: null, waitUntilMs: null },
      { ...entry, atMs: now, outcome: "local_cooldown", attempts: 0, upstreamStatus: null, cause: "free_lane_gate" },
    ],
  };
  const read = (value: ZenSnapshot) => zenHistory(value, "codex", "fixed-free", now);
  assert.deepEqual(read(snapshot)?.map(r => r.outcome), ["local_cooldown", "free_lane_gate", "completed"]);
  const diagnostics = {
    wire: "chat", reason: "reasoning_only", runtimeMs: 2, queueMs: 0, headersMs: 20, firstOutputMs: null, totalMs: 50,
  } as const;
  assert.deepEqual(read({ ...snapshot, version: 2, observations: [{ ...entry, diagnostics,
    outcome: "stream_error", upstreamStatus: 200 }] })?.[0].diagnostics, diagnostics);
  assert.equal(read({ ...snapshot, app: "claude" }), null);
  assert.equal(read({ ...snapshot, model: "another-free" }), null);
  assert.equal(read({ ...snapshot, windowMs: 601000 }), null);
  assert.deepEqual(read({ ...snapshot, observations: [] }), []);
  assert.deepEqual(zenHistory({ ...snapshot, observations: [entry] }, "codex", "fixed-free", now + 600_000), []);
});

test("Zen history reads only the authenticated dashboard endpoint and propagates cancellation", async (context) => {
  const { getZenObservations } = await import("./api");
  const controller = new AbortController();
  const fetch = context.mock.method(globalThis, "fetch", async (input: string, options: RequestInit) => {
    const url = new URL(input, "https://dashboard.example.test");
    assert.equal(url.pathname, "/v1/shares/alpha%2Fbeta/zen-observations");
    assert.deepEqual(Object.fromEntries(url.searchParams), {
      app: "codex", expectedProviderId: "zen+a", model: "a/free",
    });
    assert.equal(options.method ?? "GET", "GET");
    assert.equal(new Headers(options.headers).get("accept"), "application/vnd.tokenswitch.zen-observations.v2+json");
    assert.equal(options.body, undefined);
    assert.equal(options.cache, "no-store");
    assert.equal(options.redirect, "error");
    assert.equal(options.signal, controller.signal);
    return Response.json({ version: 1, model: "a/free", app: "codex", windowMs: 600000, observations: [] });
  });
  const result = await getZenObservations("alpha/beta", "codex", "zen+a", "a/free", controller.signal);
  assert.equal(fetch.mock.callCount(), 1);
  assert.deepEqual(result.observations, []);
});

test("Only v2 Codex alternatives support none and omission, with no invented effort", async (context) => {
  const row = { id: "test-free", displayName: "Test" };
  let profile: Record<string, unknown> = { ...row, mode: "none" };
  context.mock.method(globalThis, "fetch", async () => {
    const catalog = { fixed: true, models: [], alternativesV2: [profile] };
    return Response.json({ source: "opencode_zen_live_model_catalog", codexCli: catalog, claudeCode: catalog });
  });
  const base = "https://zen.router.example.test";
  const load = (app: "claude" | "codex") => loadZenCliCatalog(app, base, "router.example.test", "test", "s", "p", new AbortController().signal);
  const command = async () => zenCodexCliCommand(base, (await load("codex")).models[0], true);
  assert.ok((await command()).includes('model_reasoning_effort="none"'));
  await assert.rejects(load("claude"));
  profile = { ...row, mode: "omit" };
  assert.doesNotMatch(await command(), /model_reasoning_effort/);
  profile = { ...row, mode: "unavailable", reason: "tools" };
  const blocked = await load("codex");
  assert.equal(blocked.models.length, 0);
  assert.deepEqual(blocked.unavailable, [{ id: row.id, reason: "tools" }]);
  profile = { ...row, mode: "omit", effort: "high" };
  await assert.rejects(load("codex"));
  profile = { ...row, mode: "none", id: "$(bad)" };
  await assert.rejects(load("codex"));
});
