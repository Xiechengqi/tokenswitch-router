import type { Api, Words } from "./common";
import type { ModelLimits } from "../../../lib/share-catalog";
import { AGENT_ACCESS_API_KEY_ENV, codexAccessConfig, openCodeConfig, type OpenCodeProtocol } from "../../../lib/agent-access";
import type { ShareProviderModelPolicy } from "../../../lib/types";
import { samplePath, sampleRequest } from "./endpoints";

export function marketSearchText(w: Words) {
  return {
    notice: w("这个 Key 没有开启联网搜索。可在 Key 设置中打开。", "Web search is off. Turn it on in the key settings."),
    details: w(
      "Messages 和 Responses 支持联网搜索，需 Key 和卖家都开启。按成功次数收费，Token 另计。不能搜索时，只为搜索的请求会被拒绝，不收费。其他请求照常执行。生成图片、网页抓取和代码执行等工具会被移除。",
      "Messages and Responses support web search when both the key and seller allow it. Successful searches cost extra. If unavailable, search-only requests are declined at no charge. Other requests proceed without search. Image generation, web fetch and code execution are removed.",
    ),
  };
}

/** What the buyer connects. `other` lists the values any other client asks for. */
export type Tool = "claude" | "codex" | "gemini" | "opencode" | "curl" | "other";
export const toolNames: Record<Exclude<Tool, "other">, string> = {
  claude: "Claude Code",
  codex: "Codex",
  gemini: "Gemini CLI",
  opencode: "OpenCode",
  curl: "curl",
};
const TOOL_API = { claude: "messages", codex: "responses", gemini: "gemini" } as const satisfies Partial<
  Record<Tool, Api>
>;
/** The API a command line tool speaks. curl and other clients take any. */
export const apiOf = (tool: Tool): Api | undefined => (TOOL_API as Partial<Record<Tool, Api>>)[tool];

/** Only the tools that these APIs can serve. */
export const toolsFor = (apis: Api[], curl = true): Tool[] => [
  ...(Object.keys(TOOL_API) as (keyof typeof TOOL_API)[]).filter((tool) => apis.includes(TOOL_API[tool])),
  ...(curl ? (["opencode", "curl"] as const) : []),
  "other",
];
/** In the Token Market these tabs also explain how to switch models. */
export const marketToolsFor = (apis: Api[]) => toolsFor([...apis, "messages", "responses"]);
export const toolOf = (api: Api): Tool =>
  (Object.keys(TOOL_API) as (keyof typeof TOOL_API)[]).find((tool) => TOOL_API[tool] === api) ?? "curl";

/** The API to show first: one that can be called now, and the one this model is made for when it can. */
export function firstApi(model: string, apis: Api[], ready: (api: Api) => boolean): Api {
  const native: Api = /^claude/i.test(model) ? "messages" : /^gemini/i.test(model) ? "gemini" : "responses";
  const open = apis.filter(ready);
  const from = open.length ? open : apis;
  return from.includes(native) ? native : (from[0] ?? native);
}

const quote = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'";
const psQuote = (value: string) => "'" + value.replaceAll("'", "''") + "'";

export function policyModels(policy?: ShareProviderModelPolicy) {
  if (policy?.mode === "single") return [policy.upstreamModel];
  return policy?.requestFilter?.mode === "allowlist" ? policy.requestFilter.models : [];
}

export const maskKey = (key: string) => key.length > 14 ? key.slice(0, 8) + "••••" + key.slice(-6) : "••••••••";

export function openCodeProtocol(api: Api): OpenCodeProtocol {
  return api === "messages" ? "claude" : api === "responses" ? "codex" : api;
}

export type Step = { target: "terminal" | "~/.codex/config.toml" | "opencode.json"; code: string };
type Setup = {
  baseUrl: string;
  model: string;
  key: string;
  api: Api;
  limits?: ModelLimits;
  share?: boolean;
  responsesWebsocket?: boolean;
  allowWebSearch?: boolean;
  sampleModel?: string | null;
  powershell?: boolean;
};

/** The steps with the key in them, each with the preview that hides it. */
export function pasteSteps(tool: Tool, setup: Setup, placeholder: string) {
  if (tool === "other") return [];
  const key = setup.key || placeholder;
  const shown = setupSteps(tool, { ...setup, key: setup.key ? maskKey(key) : placeholder });
  return setupSteps(tool, { ...setup, key }).map((step, i) => ({
    ...step, masked: step.code === shown[i].code ? undefined : shown[i].code,
  }));
}

/** What to paste, in order. */
export function setupSteps(
  tool: Exclude<Tool, "other">,
  { baseUrl, model, key, api, limits, share = false, responsesWebsocket = false, allowWebSearch, sampleModel, powershell = false }: Setup,
): Step[] {
  const setModel = !share || !!model;
  const env = (name: string, value: string) => powershell
    ? "$env:" + name + " = " + psQuote(value)
    : "export " + name + "=" + quote(value);
  switch (tool) {
    case "claude":
      return [
        {
          target: "terminal",
          code: [
            env("ANTHROPIC_BASE_URL", baseUrl),
            env("ANTHROPIC_AUTH_TOKEN", key),
            // Background tasks default to a model this key may not reach.
            ...(setModel ? [env("ANTHROPIC_MODEL", model), env("ANTHROPIC_DEFAULT_HAIKU_MODEL", model)] : []),
            "claude",
          ].join("\n"),
        },
      ];
    case "codex": {
      const keyName = share ? AGENT_ACCESS_API_KEY_ENV : "TOKEN_MARKET_KEY";
      const provider = codexAccessConfig(baseUrl + "/v1", share && responsesWebsocket, allowWebSearch, keyName);
      return [
        {
          target: "~/.codex/config.toml",
          code: (setModel ? `model = ${JSON.stringify(model)}\n` : "") + provider,
        },
        { target: "terminal", code: [env(keyName, key), "codex"].join("\n") },
      ];
    }
    case "opencode": {
      const id = model || sampleModel;
      if (!id) return [];
      return [
        { target: "opencode.json", code: openCodeConfig(baseUrl, openCodeProtocol(api), id, limits) },
        { target: "terminal", code: [env(AGENT_ACCESS_API_KEY_ENV, key), "opencode"].join("\n") },
      ];
    }
    case "gemini":
      return [
        {
          target: "terminal",
          code: [
            env("GOOGLE_GEMINI_BASE_URL", baseUrl), env("GEMINI_API_KEY", key),
            setModel ? "gemini -m " + (powershell ? psQuote : quote)(model) : "gemini",
          ].join("\n"),
        },
      ];
    case "curl":
      if (share && !model) {
        if (!sampleModel) return [];
        model = sampleModel;
      }
      return [
        {
          target: "terminal",
          code: [
            "curl -N " + quote(baseUrl + samplePath(api, model)),
            "  -H " + quote((share && api === "gemini" ? "x-goog-api-key: " : "Authorization: Bearer ") + key),
            ...(share && api === "messages" ? ["  -H 'anthropic-version: 2023-06-01'"] : []),
            "  -H 'Content-Type: application/json'",
            "  -d " + quote(JSON.stringify(sampleRequest(api, model, "Hello"))),
          ].join(" \\\n"),
        },
      ];
  }
}
