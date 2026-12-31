import assert from "node:assert/strict";
import test from "node:test";
import presentation from "@/lib/generated/provider-presentation.json";
import catalog from "@/lib/generated/token-market-suppliers.json";
import {
  apiApps,
  apiGap,
  canLinkModel,
  providerName,
  supplierChoices,
  supplierIcon,
  supplierApis,
  supplierApiDraft,
  unavailableReason,
} from "./suppliers";
import type { Api } from "./common";

const zh = (text: string) => text;
const en = (_: string, text: string) => text;
const config = {
  providerTypes: Object.keys(catalog),
  apiCapabilities: {
    claude_oauth: ["messages"],
    codex_oauth: ["responses", "messages", "chat"],
    devin_oauth: ["responses", "messages", "chat"],
    muse_web: ["chat"],
  } as Record<string, Api[]>,
  apiBlocks: { muse_web: "no_token_receipt" },
  suppliers: {},
};

test("new suppliers start with all supported APIs, saved choices and model overrides stay explicit", () => {
  const draft = { ...config, apiRules: {} };
  const all = ["responses", "messages", "chat"];
  assert.deepEqual(supplierApiDraft(draft, "codex_oauth").selected, all);
  assert.deepEqual(supplierApiDraft(draft, "muse_web").selected, []);
  const saved = {
    ...draft,
    suppliers: { codex_oauth: 100000, devin_oauth: 200000 },
    apiRules: { codex_oauth: ["responses"], devin_oauth: [] } as Record<string, Api[]>,
    products: [{ model: "m", apiRules: { codex_oauth: ["responses"] } }],
  };
  const { selected, missing, enableAll } = supplierApiDraft(saved, "codex_oauth");
  assert.deepEqual(selected, ["responses"]);
  assert.deepEqual(missing, ["messages", "chat"]);
  assert.deepEqual(supplierApiDraft(saved, "devin_oauth").selected, []);
  const next = { ...saved, ...enableAll };
  assert.deepEqual(next.apiRules, { codex_oauth: all, devin_oauth: [] });
  assert.deepEqual(supplierApiDraft(next, "codex_oauth").missing, []);
  assert.deepEqual(next.products[0].apiRules.codex_oauth, ["responses"]);
  assert.deepEqual(saved.apiRules.codex_oauth, ["responses"]);
});

test("API gaps mention exactly the affected tools", () => {
  assert.equal(apiGap(["messages"], zh), "还没开放 Messages，Claude Code 用不了。");
  assert.equal(apiGap(["chat"], zh), "还没开放 Chat Completions，多数聊天软件用不了。");
  assert.equal(apiGap(["gemini"], zh), "还没开放 Gemini，Gemini CLI 用不了。");
  assert.equal(apiGap(["responses"], en), "Responses is off, so Codex can't use it.");
  assert.equal(apiGap(["messages", "chat"], en),
    "Messages and Chat Completions are off, so Claude Code and most chat apps can't use it.");
  assert.equal(apiGap(["messages", "chat"], zh), "还没开放 Messages、Chat Completions，Claude Code 和多数聊天软件用不了。");
  assert.equal(apiGap(["messages", "gemini"], zh), "还没开放 Messages、Gemini，Claude Code 和 Gemini CLI 用不了。");
  assert.equal(apiApps(en).gemini, "Gemini CLI");
});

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
    const ids = [...supplierChoices(config, "", w), "router_verified"];
    assert.equal(ids.length, active.length);
    assert.equal(new Set(ids.map((id) => providerName(id, w))).size, active.length);
    for (const id of ids) assert.ok(Object.hasOwn(presentation.icons, supplierIcon(id)!), id);
  }
  assert.equal(catalog.codex.familyId, "family.openai_api_key");
  assert.equal(catalog.codex_oauth.familyId, "family.openai_oauth");
  assert.equal(catalog.router_verified.familyId, "family.custom_http");
  assert.equal(providerName("cursor_apikey", en), "Cursor API");
});

test("search includes Client names, family IDs, and translations", () => {
  assert.deepEqual(supplierChoices(config, "  Devin OAuth ", zh), ["devin_oauth"]);
  assert.deepEqual(supplierChoices(config, "百炼 国际", en), ["bailian_coding_plan_global"]);
  assert.deepEqual(supplierChoices(config, "智谱", zh).sort(), ["zhipu_glm_cn", "zhipu_glm_global"]);
  assert.deepEqual(supplierChoices(config, "openai_api_key", zh), ["codex"]);
  // Custom sources have their own section and are never a brand to pick.
  assert.deepEqual(supplierChoices(config, "自定义", zh), []);
  assert.equal(providerName("router_verified", zh), "自定义来源");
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
