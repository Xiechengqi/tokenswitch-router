import assert from "node:assert/strict";
import test from "node:test";

import catalog from "./generated/agent-client-compatibility.json";
import { AGENT_KEYS } from "./agent-detection";
import { reportedClientAgentKey, reportedClientLabel, usableClientsForShare, verifiedClientsFor } from "./agent-client-compatibility";

test("the exported catalog carries only public fields", () => {
  for (const entry of catalog.entries) {
    assert.deepEqual(
      Object.keys(entry).filter((key) => !["providerType", "app", "client", "clientVersion", "status", "verificationLevel", "verifiedAt"].includes(key)),
      [],
    );
  }
  for (const family of catalog.families) {
    if (family.agentKey !== null) assert.ok((AGENT_KEYS as readonly string[]).includes(family.agentKey), family.key);
  }
});

test("clients are matched by Provider type and App", () => {
  const codex = verifiedClientsFor({ app: "codex", providerType: "devin_oauth" }).map((client) => client.client);
  assert.ok(codex.includes("codex"));
  assert.ok(codex.includes("workbuddy"));
  assert.ok(!codex.includes("claude-code"));
  const claude = verifiedClientsFor({ app: "claude", providerType: "devin_oauth" }).map((client) => client.client);
  assert.deepEqual(claude, ["claude-code"]);
});

test("a missing or unknown Provider type shows nothing", () => {
  assert.deepEqual(verifiedClientsFor({ app: "codex" }), []);
  assert.deepEqual(verifiedClientsFor({ app: "codex", providerType: " " }), []);
  assert.deepEqual(verifiedClientsFor({ app: "codex", providerType: "custom_provider" }), []);
});

test("the share line lists each usable client once", () => {
  const clients = usableClientsForShare([
    { app: "claude", providerType: "devin_oauth" },
    { app: "codex", providerType: "devin_oauth" },
    { app: "codex", providerType: "devin_oauth" },
  ]);
  const keys = clients.map((client) => client.client);
  assert.equal(new Set(keys).size, keys.length);
  assert.ok(keys.includes("claude-code") && keys.includes("codex") && keys.includes("workbuddy"));
  assert.ok(clients.every((client) => client.status === "supported" || client.status === "partial"));
});

test("reported clients read as product name and version", () => {
  assert.equal(reportedClientLabel("workbuddy", "5.11.3"), "WorkBuddy 5.11.3");
  assert.equal(reportedClientLabel("codex", null), "Codex");
  assert.equal(reportedClientLabel("future-agent", "1.0"), "future-agent 1.0");
  assert.equal(reportedClientLabel("other", "1.0"), null);
  assert.equal(reportedClientLabel(undefined, "1.0"), null);
  assert.equal(reportedClientAgentKey("claude-code"), "claude-code");
  assert.equal(reportedClientAgentKey("workbuddy"), null);
});
