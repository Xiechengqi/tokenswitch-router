import assert from "node:assert/strict";
import test from "node:test";

import { clientMatchesQuery, shareMatchesQuery } from "@/components/dashboard/board-search";
import type { DashboardClient, ShareAppProvider, ShareRequestLog, ShareView } from "@/lib/types";

function share(overrides: Partial<ShareView> = {}): ShareView {
  return {
    shareId: "s1",
    capacityPoolId: "s1",
    shareName: "s1",
    freeAccess: false,
    subdomain: "s1",
    appType: "codex",
    tokenLimit: 1_000,
    parallelLimit: 3,
    tokensUsed: 0,
    requestsCount: 0,
    shareStatus: "active",
    createdAt: "2026-08-20T00:00:00Z",
    expiresAt: "2026-08-25T00:00:00Z",
    isOnline: true,
    routeState: "active",
    activeRequests: 0,
    onlineRate24h: 100,
    ...overrides,
  };
}

const provider = (app: string, upstreamModel?: string, overrides: Partial<ShareAppProvider> = {}): ShareAppProvider => ({
  id: "p-" + app, name: "Supplier", app,
  modelPolicy: upstreamModel ? { mode: "single", upstreamModel } : { mode: "passthrough" },
  ...overrides,
});

const request = (model: string, statusCode: number, appType = "claude"): ShareRequestLog =>
  ({ requestId: model, appType, model, statusCode }) as ShareRequestLog;

function expectMatches(value: ShareView, hits: string[], misses: string[]) {
  for (const query of hits) assert.equal(shareMatchesQuery(value, query), true, query);
  for (const query of misses) assert.equal(shareMatchesQuery(value, query), false, query);
}

test("a fixed model is found however its name is typed", () => {
  expectMatches(share({
    bindings: { codex: "p-codex" },
    appProviders: { codex: [provider("codex", "gpt-6.3-astra")] },
  }), ["gpt-6.3", "gpt 6.3 astra", "astra", "codex"], ["opus", "claude"]);
});

test("neither the site's domain nor the protocol makes a GLM Share a GPT or Claude one", () => {
  expectMatches(share({
    ownerEmail: "r***r@sgptokenswitch.cc",
    shareName: "r***r@sgptokenswitch.cc",
    bindings: { claude: "p-claude", codex: "p-codex" },
    appProviders: {
      // Zhipu's API-key supplier reports the protocol as its type.
      claude: [provider("claude", "glm-5.3-flash", { providerType: "claude", kind: "claude" })],
      codex: [provider("codex", "glm-5.3-flash", { providerType: "codex" })],
    },
  }), ["glm", "glm 5.3", "codex", "supplier", "@sgptokenswitch.cc"], ["gpt", "claude", "token"]);
});

test("a passthrough Share is known by its successful requests only", () => {
  const claude = { appType: "claude", bindings: { claude: "p-claude" }, appProviders: { claude: [provider("claude")] } };
  expectMatches(share({
    ...claude,
    recentRequests: [request("claude-opus-5-6", 200), request("claude-sonnet-5-6", 404), request("gpt-6.3-astra", 200, "codex")],
  }), ["opus 5.6", "claude"], ["sonnet", "astra"]);
  expectMatches(share({
    ...claude, recentRequests: [{ ...request("claude-opus-5-6", 200), actualModel: "glm-5.3-flash" }],
  }), ["glm"], ["opus"]);
  expectMatches(share(claude), ["claude"], ["opus"]);
});

test("a supplier the Share is not bound to does not count", () => {
  expectMatches(share({
    bindings: { codex: "p-codex" },
    appProviders: {
      codex: [provider("codex", "gpt-6.3-astra"), provider("codex", "glm-5.3-flash", { id: "spare", name: "Spare" })],
      gemini: [provider("gemini", "gemini-ultra", { name: "Gemini", providerType: "gemini_api" })],
    },
  }), ["astra"], ["gemini", "spare", "glm"]);
});

test("an old Share without bindings is still found by name", () => {
  expectMatches(share({ shareName: "Old Friend" }), ["old friend", "codex"], ["astra"]);
});

test("a query of separators only is not compared with models", () => {
  expectMatches(share({
    bindings: { codex: "p-codex" },
    appProviders: { codex: [provider("codex", "gpt-6.3-astra")] },
  }), [], ["-", "."]);
});

test("a Client is found by its own address, not by the site's domain", () => {
  const client = {
    installation: { id: "i1", platform: "linux", appVersion: "1", createdAt: "", lastSeenAt: "", ownerEmail: "r***r@sgptokenswitch.cc" },
    clientTunnel: { ownerEmail: "r***r@sgptokenswitch.cc", subdomain: "x", tunnelUrl: "https://x.sgptokenswitch.cc", enabled: true, online: true, routeState: "active" },
  } as DashboardClient;
  assert.equal(clientMatchesQuery(client, "gpt"), false);
  assert.equal(clientMatchesQuery(client, "x.sgptokenswitch.cc"), true);
  assert.equal(clientMatchesQuery(client, "@sgptokenswitch.cc"), true);
});
