import assert from "node:assert/strict";
import test from "node:test";

import catalog from "./generated/agent-client-compatibility.json";
import { AGENT_KEYS } from "./agent-detection";
import type { ShareView } from "./types";
import { createHash } from "node:crypto";
import {
  compatibilityFor,
  groupReviews,
  compatibilityDue,
  shareCompatibilityApp,
  marketCompatibilityApp,
  reportedClientAgentKey,
  reportedClientLabel,
  usableClientsForShare,
  verifiedClientsFor,
} from "./agent-client-compatibility";

test("the exported catalog carries only public fields", () => {
  const { catalogVersion, ...payload } = catalog;
  assert.equal(catalogVersion, createHash("sha256").update(JSON.stringify(payload)).digest("hex"));
  assert.equal(catalog.schemaVersion, 2);
  for (const entry of catalog.entries) {
    assert.deepEqual(
      Object.keys(entry).filter(
        (key) =>
          ![
            "familyId",
            "profileId",
            "site",
            "protocol",
            "minClientVersion",
            "capabilities",
            "publicLimitations",
            "providerType",
            "app",
            "client",
            "clientVersion",
            "status",
            "verificationLevel",
            "verifiedAt",
          ].includes(key),
      ),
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
  assert.ok(claude.includes("claude-code") && !claude.includes("codex"));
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
  assert.equal(reportedClientAgentKey("workbuddy"), "workbuddy");
  assert.equal(reportedClientAgentKey("codebuddy"), "codebuddy");
});

test("family, site, profile, protocol and Client version do not leak across interfaces", () => {
  const codex = { app: "codex", providerType: "codex" };
  assert.equal(compatibilityFor(codex).known, false);
  const official = { ...codex, familyId: "family.openai_api_key" };
  assert.equal(compatibilityFor(official).known, true);
  assert.equal(compatibilityFor({ ...official, providerType: "devin_oauth" }).known, false);
  assert.equal(compatibilityFor({ ...official, profileId: "codex.devin_oauth" }).known, false);
  const buddy = { app: "codex", providerType: "workbuddy_oauth" };
  assert.equal(verifiedClientsFor(buddy).length, 0);
  assert.equal(compatibilityFor({ ...buddy, site: "intl" }).conditional.length, 1);
  assert.equal(verifiedClientsFor({ ...buddy, site: "cn" })[0].client, "codex");
  const result = compatibilityFor(official);
  assert.deepEqual(result.candidates.find((c) => c.key === "pi")?.protocols, ["responses", "chat"]);
  assert.ok(!result.candidates.some((c) => c.key === "claude-code"));
  const devin = { app: "codex", familyId: "family.devin_oauth" };
  const record = verifiedClientsFor(devin).find((item) => item.client === "codex")!;
  const regression = { ...record, status: "known_issue" as const, clientVersion: "1.0.0", minClientVersion: "2.10.0" };
  for (const clientBuild of [undefined, "invalid", "2.9.0"]) {
    assert.equal(compatibilityFor({ ...devin, clientBuild }, [regression]).clients.length, 0);
  }
  const recent = compatibilityFor({ ...devin, clientBuild: "2.10.0" }, [regression, record]).clients;
  assert.equal(recent[0].status, "known_issue");
  assert.equal(recent[0].history[0].clientVersion, record.clientVersion);
  assert.equal(compatibilityDue("2026-01-01", Date.parse("2026-03-02T23:59:59Z")), false);
  assert.equal(compatibilityDue("2026-01-01", Date.parse("2026-03-03T00:00:00Z")), true);
});

test("only the bound interface contributes and unavailable Apps do not count", () => {
  const share = {
    bindings: { codex: "bound" },
    appProviders: {
      codex: [
        { id: "decoy", app: "codex", providerType: "opencode_zen", isCurrent: true },
        {
          id: "bound",
          app: "codex",
          providerType: "devin_oauth",
          modelPolicy: { mode: "passthrough", requestFilter: { mode: "allowlist", models: ["x"] } },
        },
      ],
    },
  } as unknown as ShareView;
  const input = (enabled = true, disabled = false) => shareCompatibilityApp(share, "codex", enabled, disabled);
  assert.equal(input().restriction, "allowlist");
  assert.equal(input().providerType, "devin_oauth");
  assert.equal(usableClientsForShare([input(false), input(true, true)]).length, 0);
  share.appRuntimes = { codex: { providerType: "opencode_zen" } };
  assert.equal(input().blocked, "unbound");
  delete share.bindings!.codex;
  assert.equal(input().blocked, "unbound");
  const market = marketCompatibilityApp({
    app: "codex",
    providerType: "devin_oauth",
    providerFamily: "other",
    modelMode: "fixed",
    healthState: "healthy",
    agentCompatibility: {},
  });
  assert.equal(compatibilityFor(market).known, false);
  assert.equal(market.restriction, "fixed");
});

// The same exported records exercise both implementations without a second checkout.
test("every scoped contract record resolves to its own API and protocol", () => {
  for (const entry of catalog.entries) {
    const input = {
      app: entry.app,
      familyId: entry.familyId,
      providerType: entry.providerType,
      site: entry.site,
      clientBuild: (entry as { minClientVersion?: string }).minClientVersion,
    };
    const result = compatibilityFor(input);
    const row = result.clients.find((client) => client.client === entry.client && client.protocol === entry.protocol);
    assert.ok(row, JSON.stringify(input));
    assert.ok([row, ...row.history].some((r) => r.clientVersion === entry.clientVersion && r.status === entry.status));
    assert.ok(!result.candidates.some((client) => client.key === entry.client && client.protocols.some((p) => p === entry.protocol)));
  }
  const devin = usableClientsForShare(["claude", "codex"].map((app) => ({ app, familyId: "family.devin_oauth" })));
  assert.equal(devin.filter((entry) => entry.client === "pi").length, 1);
  assert.equal(devin.find((entry) => entry.client === "pi")?.verificationLevel, "fixture_verified");
  assert.equal(verifiedClientsFor({ app: "codex", familyId: "family.opencode_zen" })[0].verificationLevel, "live_verified");
});

test("a legacy primary provider is scoped to its own ID and App", () => {
  const legacy = { appType: "codex", providerId: "p", upstreamProvider: { providerType: "devin_oauth" } } as ShareView;
  assert.equal(shareCompatibilityApp(legacy, "codex", true, false).providerType, "devin_oauth");
  assert.equal(shareCompatibilityApp(legacy, "claude", true, false).blocked, "unbound");
  legacy.bindings = { codex: "other" };
  assert.equal(shareCompatibilityApp(legacy, "codex", true, false).providerType, undefined);
});

test("identical Pi evidence shares one row until a protocol has a different verdict", () => {
  const rows = verifiedClientsFor({ app: "codex", familyId: "family.devin_oauth" }).filter((review) => review.client === "pi");
  const grouped = groupReviews(rows);
  assert.equal(grouped.length, 1);
  assert.deepEqual(grouped[0].protocols.sort(), ["chat", "responses"]);
  assert.equal(groupReviews([rows[0], { ...rows[1], status: "known_issue" }]).length, 2);
});
