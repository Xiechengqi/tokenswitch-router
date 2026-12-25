import type { Api } from "./common";
import { samplePath, sampleRequest } from "./endpoints";

/** What the buyer connects. `other` lists the values any other client asks for. */
export type Tool = "claude" | "codex" | "gemini" | "curl" | "other";
export const toolNames: Record<Exclude<Tool, "other">, string> = {
  claude: "Claude Code",
  codex: "Codex",
  gemini: "Gemini CLI",
  curl: "curl",
};
const TOOL_API = { claude: "messages", codex: "responses", gemini: "gemini" } as const satisfies Partial<
  Record<Tool, Api>
>;
/** The API a command line tool speaks. curl and other clients take any. */
export const apiOf = (tool: Tool): Api | undefined => (TOOL_API as Partial<Record<Tool, Api>>)[tool];

/** Only the tools that these APIs can serve. */
export const toolsFor = (apis: Api[]): Tool[] => [
  ...(Object.keys(TOOL_API) as (keyof typeof TOOL_API)[]).filter((tool) => apis.includes(TOOL_API[tool])),
  "curl",
  "other",
];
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
const env = (name: string, value: string) => "export " + name + "=" + quote(value);

export type Step = { target: "terminal" | "~/.codex/config.toml"; code: string };

/** What to paste, in order. */
export function setupSteps(
  tool: Exclude<Tool, "other">,
  { baseUrl, model, key, api }: { baseUrl: string; model: string; key: string; api: Api },
): Step[] {
  switch (tool) {
    case "claude":
      return [
        {
          target: "terminal",
          code: [
            env("ANTHROPIC_BASE_URL", baseUrl),
            env("ANTHROPIC_AUTH_TOKEN", key),
            env("ANTHROPIC_MODEL", model),
            // Background tasks default to a model this key may not reach.
            env("ANTHROPIC_DEFAULT_HAIKU_MODEL", model),
            "claude",
          ].join("\n"),
        },
      ];
    case "codex":
      return [
        {
          target: "~/.codex/config.toml",
          code: [
            `model = ${JSON.stringify(model)}`,
            'model_provider = "tokenswitch"',
            "",
            "[model_providers.tokenswitch]",
            'name = "TokenSwitch"',
            `base_url = ${JSON.stringify(baseUrl + "/v1")}`,
            'env_key = "TOKEN_MARKET_KEY"',
            'wire_api = "responses"',
          ].join("\n"),
        },
        { target: "terminal", code: [env("TOKEN_MARKET_KEY", key), "codex"].join("\n") },
      ];
    case "gemini":
      return [
        {
          target: "terminal",
          code: [env("GOOGLE_GEMINI_BASE_URL", baseUrl), env("GEMINI_API_KEY", key), "gemini -m " + quote(model)].join(
            "\n",
          ),
        },
      ];
    case "curl":
      return [
        {
          target: "terminal",
          code: [
            "curl -N " + quote(baseUrl + samplePath(api, model)),
            "  -H " + quote("Authorization: Bearer " + key),
            "  -H 'Content-Type: application/json'",
            "  -d " + quote(JSON.stringify(sampleRequest(api, model, "Hello"))),
          ].join(" \\\n"),
        },
      ];
  }
}
