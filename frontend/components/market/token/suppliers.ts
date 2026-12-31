import catalog from "@/lib/generated/token-market-suppliers.json";
import presentation from "@/lib/generated/provider-marks.json";
import { apiIds, apiList, apiNames } from "./endpoints";
import type { Api, Words } from "./common";
import type { Config } from "./settings-draft";

// Display historical orders and Key scopes without making old IDs selectable.
const legacy = new Map<string, [string, string]>([
  ["openai", ["OpenAI", "openai"]],
  ["openai_api", ["OpenAI API", "openai"]],
  ["codex_api", ["OpenAI API", "openai"]],
  ["claude_auth", ["Claude", "claude"]],
  ["gemini_cli", ["Gemini CLI", "gemini"]],
  ["antigravity_oauth", ["Antigravity", "gemini"]],
  ["agy_oauth", ["Antigravity CLI", "gemini"]],
  ["deepseek_account", ["DeepSeek", "deepseek"]],
  ["cursor_oauth", ["Cursor", "cursor"]],
  ["cursor_apikey", ["Cursor API", "cursor"]],
  ["aws_bedrock", ["AWS Bedrock", "aws"]],
]);

const families = new Map<string, { familyId: string; en: string; zh?: string }>(Object.entries(catalog));
const metadata = new Map(Object.entries(presentation.families));
const categories = new Map(Object.entries(presentation.categories));

function familyOf(id: string) {
  const family = families.get(id);
  return family && metadata.get(family.familyId);
}

export function supplierIcon(id: string) {
  return familyOf(id)?.icon ?? legacy.get(id)?.[1];
}

export function providerName(id: string, w: Words) {
  if (id === "router_verified") return w("自定义来源", "Custom source");
  const family = families.get(id);
  return family ? w(family.zh ?? family.en, family.en) : (legacy.get(id)?.[0] ?? id);
}

type Catalog = Pick<Config, "providerTypes" | "apiCapabilities" | "apiBlocks" | "suppliers">;

export function supplierApis(config: Catalog, id: string) {
  return config.apiBlocks?.[id] ? [] : apiIds.filter((api) => config.apiCapabilities?.[id]?.includes(api));
}

export function supplierApiDraft(config: Catalog & Pick<Config, "apiRules">, id: string) {
  const max = supplierApis(config, id);
  const selected = Object.hasOwn(config.suppliers, id) ? config.apiRules[id] ?? [] : max;
  return {
    max,
    selected,
    missing: max.filter((api) => !selected.includes(api)),
    enableAll: { apiRules: { ...config.apiRules, [id]: max } },
  };
}

export const apiApps = (w: Words) => ({
  responses: "Codex",
  messages: "Claude Code",
  chat: w("多数聊天软件", "most chat apps"),
  gemini: "Gemini CLI",
});

export function apiGap(missing: Api[], w: Words) {
  const names = apiList(missing, w);
  const apps = apiApps(w);
  const tools = new Intl.ListFormat(w("zh-CN", "en")).format(missing.map((id) => apps[id]));
  return w(
    `还没开放 ${names}，${tools}用不了。`
      .replace(/([a-zA-Z])(\p{Script=Han})/gu, "$1 $2")
      .replace(/(\p{Script=Han})([a-zA-Z])/gu, "$1 $2"),
    `${names} ${missing.length === 1 ? "is" : "are"} off, so ${tools} can't use it.`,
  );
}

export function canLinkModel(config: Catalog, id: string) {
  return supplierApis(config, id).length > 0;
}

export function unavailableReason(config: Catalog, id: string, w: Words) {
  return config.apiBlocks?.[id] === "no_token_receipt"
    ? w("上游不返回 Token 用量，暂时无法计费", "The upstream does not report token usage for billing")
    : w("当前版本没有可用的市场 API", "No market API is available in this version");
}

export function supplierChoices(config: Catalog, query: string, w: Words) {
  const words = query.toLowerCase().trim().split(/\s+/);
  return [...new Set(config.providerTypes ?? [])]
    .filter((id) => {
      const entry = families.get(id);
      if (!entry || id === "router_verified" || Object.hasOwn(config.suppliers, id)) return false;
      const category = categories.get(familyOf(id)?.category ?? "");
      const search = [
        id,
        entry.familyId,
        entry.zh,
        entry.en,
        providerName(id, w),
        category?.zh,
        category?.en,
        ...supplierApis(config, id).map((api) => apiNames[api]),
      ]
        .join(" ")
        .toLowerCase()
        .replaceAll("_", " ");
      return words.every((word) => search.includes(word.replaceAll("_", " ")));
    })
    .sort((a, b) => providerName(a, w).localeCompare(providerName(b, w)));
}
