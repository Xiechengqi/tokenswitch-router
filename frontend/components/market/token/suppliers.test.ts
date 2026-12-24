import assert from "node:assert/strict";
import test from "node:test";
import presentation from "@/lib/generated/provider-presentation.json";
import catalog from "@/lib/generated/token-market-suppliers.json";
import {
  canLinkModel,
  providerName,
  supplierChoices,
  supplierIcon,
  supplierApis,
  unavailableReason,
} from "./suppliers";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const config = {
  providerTypes: Object.keys(catalog),
  apiCapabilities: {
    claude_oauth: { messages: "both" },
    codex_oauth: { responses: "both", messages: "both", chat: "both" },
    devin_oauth: { responses: "both", messages: "both", chat: "both" },
    muse_web: { chat: "both" },
  } as const,
  apiBlocks: { muse_web: "no_token_receipt" },
  suppliers: {},
};

test("every creatable Client family appears once with its own logo and a distinct name", () => {
  const retired = new Set([
    "family.google_oauth",
    "family.cursor_oauth",
    "family.cursor_api_key",
    "family.antigravity_oauth",
    "family.antigravity_cli",
    "family.deepseek_account",
  ]);
  const active = Object.keys(presentation.families).filter((family) => !retired.has(family));
  assert.deepEqual(
    Object.values(catalog)
      .map((s) => s.familyId)
      .sort(),
    active.sort(),
  );
  for (const w of [zh, en]) {
    const ids = supplierChoices(config, "", w);
    assert.equal(ids.length, active.length);
    assert.equal(new Set(ids.map((id) => providerName(id, w))).size, active.length);
    for (const id of ids) assert.ok(Object.hasOwn(presentation.icons, supplierIcon(id)!), id);
  }
  assert.equal(catalog.codex.familyId, "family.openai_api_key");
  assert.equal(catalog.codex_oauth.familyId, "family.openai_oauth");
  assert.equal(catalog.router_verified.familyId, "family.custom_http");
  assert.equal(providerName("cursor_apikey", en), "Cursor API");
});

test("search includes Client names, family IDs, translations and verified custom supply", () => {
  assert.deepEqual(supplierChoices(config, "  Devin OAuth ", zh), ["devin_oauth"]);
  assert.deepEqual(supplierChoices(config, "百炼 国际", en), ["bailian_coding_plan_global"]);
  assert.deepEqual(supplierChoices(config, "智谱", zh).sort(), ["zhipu_glm_cn", "zhipu_glm_global"]);
  assert.deepEqual(supplierChoices(config, "openai_api_key", zh), ["codex"]);
  for (const query of ["自定义", "custom", "官验"]) {
    assert.deepEqual(supplierChoices(config, query, zh), ["router_verified"]);
  }
  assert.deepEqual(supplierChoices(config, "unknown", zh), []);
});

test("the API list comes from Router execution capabilities and blocked entries cannot be linked", () => {
  assert.deepEqual(supplierApis(config, "claude_oauth"), ["messages"]);
  assert.deepEqual(supplierApis(config, "devin_oauth"), ["responses", "messages", "chat"]);
  assert.deepEqual(supplierChoices(config, "devin chat", en), ["devin_oauth"]);
  assert.equal(canLinkModel(config, "muse_web"), false);
  assert.match(unavailableReason(config, "muse_web", en), /token usage/);
  assert.equal(canLinkModel(config, "codex_oauth"), true);
  const older = {
    apiCapabilities: {},
    providerTypes: ["codex", "openrouter", "openrouter", "cursor_oauth"],
    suppliers: { codex: 1 },
  };
  assert.deepEqual(supplierChoices(older, "", en), ["openrouter"]);
  assert.equal(canLinkModel(older, "openrouter"), false);
  assert.deepEqual(supplierChoices({ ...older, providerTypes: [] }, "", en), []);
});
