// Plan §8: how each CLI reaches the unified entry for its Agent layer.
//
// Every snippet is built from the Router's `apiBaseUrl` and uses placeholders
// for the API key and model. Each CLI supplies its own request fingerprint.
//
// Every snippet records the base form the CLI documents. The Router accepts
// that form with or without `/v1`, so these notes no longer warn about it.
import type { ModelLimits } from "./share-catalog";
import type { AgentKey } from "@/lib/types";
import type { ModelRoutingProtocol } from "@/lib/model-routing";

/**
 * agy's `openai` gateway wire protocol appends `/v1/chat/completions` itself
 * (binary analysis of `buildGatewayHTTPRequest`), so its canonical base carries
 * no version segment. Keep that form rather than relying on Router correction.
 */
export const AGY_OPENAI_GATEWAY_BASE_SUFFIX = "" as "" | "/v1";
/** Placeholders shown in snippets; the user substitutes their own values. */
export const AGENT_ACCESS_API_KEY_ENV = "TOKENSWITCH_API_KEY";
export const AGENT_ACCESS_API_KEY_PLACEHOLDER = "<YOUR_API_KEY>";
export const AGENT_ACCESS_MODEL_PLACEHOLDER = "<MODEL>";
export const AGENT_ACCESS_PROVIDER_ID = "tokenswitch";

export type AgentAccessVersionSegment = "none" | "v1" | "v1beta";
export type AgentAccessLanguage = "shell" | "toml" | "json" | "text";
/** Notes the UI translates (`modelHub.agent.access.note.*`). */
export type AgentAccessNote = "noVersion" | "noVersionPi" | "v1beta" | "httpsOnly" | "buddyChat" | "freehandGateway";

export type AgentAccessSnippet = {
  /** Stable across renders, e.g. `pi:anthropic-messages`. */
  id: string;
  agentKey: AgentKey;
  protocol: ModelRoutingProtocol;
  /** Technical name of the variant (wire protocol, npm package, env mode). */
  variant: string;
  /** Where the snippet goes; null for shell environment variables. */
  file: string | null;
  language: AgentAccessLanguage;
  /** The base URL the CLI is given. */
  baseUrl: string;
  versionSegment: AgentAccessVersionSegment;
  notes: AgentAccessNote[];
  code: string;
};

/** `apiBaseUrl` without trailing slashes. */
export function agentEntryBase(apiBaseUrl: string): string {
  return apiBaseUrl.trim().replace(/\/+$/, "");
}

function withVersion(base: string, segment: AgentAccessVersionSegment) {
  return segment === "none" ? base : `${base}/${segment}`;
}

const json = (value: unknown) => JSON.stringify(value, null, 2);
const tomlString = (value: string) => JSON.stringify(value);

type Spec = Omit<AgentAccessSnippet, "id" | "agentKey" | "baseUrl" | "code" | "notes"> & {
  notes?: AgentAccessNote[];
  render: (baseUrl: string, allowWebSearch: boolean) => string;
};

function claudeCodeSpecs(): Spec[] {
  const env = (baseUrl: string) => [
    `export ANTHROPIC_BASE_URL=${tomlString(baseUrl)}`,
    `export ANTHROPIC_AUTH_TOKEN=${tomlString(AGENT_ACCESS_API_KEY_PLACEHOLDER)}`,
    "claude",
  ].join("\n");
  return [
    { protocol: "claude", variant: "ANTHROPIC_BASE_URL", file: null, language: "shell",
      versionSegment: "none", notes: ["noVersion"], render: env },
  ];
}

/** `baseUrl` includes the inference /v1 path. */
export function codexAccessConfig(baseUrl: string, responsesWebsocket = false, allowWebSearch = false, keyName = AGENT_ACCESS_API_KEY_ENV): string {
  return [
    `model_provider = ${tomlString(AGENT_ACCESS_PROVIDER_ID)}`,
    ...(allowWebSearch ? [] : ['web_search = "disabled"']),
    "",
    `[model_providers.${AGENT_ACCESS_PROVIDER_ID}]`,
    'name = "TokenSwitch"',
    `base_url = ${tomlString(baseUrl)}`,
    `model_catalog_url = ${tomlString(`${baseUrl}/models`)}`,
    `wire_api = "responses"`,
    ...(responsesWebsocket ? ["supports_websockets = true"] : []),
    `env_key = ${tomlString(keyName)}`,
  ].join("\n");
}

function codexSpecs(): Spec[] {
  return [
    { protocol: "codex", variant: "responses", file: "~/.codex/config.toml", language: "toml",
      versionSegment: "v1", render: (base, search) => codexAccessConfig(base, false, search) },
  ];
}

function grokSpecs(): Spec[] {
  // Grok joins `messages` (not `v1/messages`) onto the base, so the Messages
  // backend keeps `/v1` like the OpenAI-compatible ones.
  const toml = (baseUrl: string, backend: "responses" | "messages") => [
    `[model_providers.${AGENT_ACCESS_PROVIDER_ID}]`,
    `base_url = ${tomlString(baseUrl)}`,
    `api_backend = ${tomlString(backend)}`,
    `env_key = ${tomlString(AGENT_ACCESS_API_KEY_ENV)}`,
    "",
    `[model.${AGENT_ACCESS_PROVIDER_ID}]`,
    `model = ${tomlString(AGENT_ACCESS_MODEL_PLACEHOLDER)}`,
    `model_provider = ${tomlString(AGENT_ACCESS_PROVIDER_ID)}`,
  ].join("\n");
  return [
    { protocol: "codex", variant: "responses", file: "~/.grok/config.toml", language: "toml",
      versionSegment: "v1", render: baseUrl => toml(baseUrl, "responses") },
    { protocol: "claude", variant: "messages", file: "~/.grok/config.toml", language: "toml",
      versionSegment: "v1", render: baseUrl => toml(baseUrl, "messages") },
  ];
}

function agySpecs(): Spec[] {
  return [
    { protocol: "gemini", variant: "GEMINI_API_KEY", file: null, language: "shell",
      versionSegment: "none", notes: ["noVersion"], render: baseUrl => [
        `export GEMINI_API_KEY=${tomlString(AGENT_ACCESS_API_KEY_PLACEHOLDER)}`,
        `export GOOGLE_GEMINI_BASE_URL=${tomlString(baseUrl)}`,
        "agy",
      ].join("\n") },
    { protocol: "gemini", variant: "gateway genai", file: null, language: "shell",
      versionSegment: "none", notes: ["noVersion", "httpsOnly"], render: baseUrl => [
        `export AGY_LLM_GATEWAY_URL=${tomlString(baseUrl)}`,
        `export AGY_LLM_GATEWAY_WIRE_PROTOCOL="genai"`,
        `export AGY_LLM_GATEWAY_HEADERS=${tomlString(`Authorization: Bearer ${AGENT_ACCESS_API_KEY_PLACEHOLDER}`)}`,
        "agy",
      ].join("\n") },
    { protocol: "codex", variant: "gateway openai", file: null, language: "shell",
      versionSegment: AGY_OPENAI_GATEWAY_BASE_SUFFIX === "/v1" ? "v1" : "none",
      notes: AGY_OPENAI_GATEWAY_BASE_SUFFIX ? ["httpsOnly"] : ["noVersion", "httpsOnly"],
      render: baseUrl => [
        `export AGY_LLM_GATEWAY_URL=${tomlString(baseUrl)}`,
        `export AGY_LLM_GATEWAY_WIRE_PROTOCOL="openai"`,
        `export AGY_LLM_GATEWAY_HEADERS=${tomlString(`Authorization: Bearer ${AGENT_ACCESS_API_KEY_PLACEHOLDER}`)}`,
        "agy",
      ].join("\n") },
  ];
}

const OPENCODE_PACKAGES: Record<ModelRoutingProtocol, { npm: string; segment: AgentAccessVersionSegment }> = {
  claude: { npm: "@ai-sdk/anthropic", segment: "v1" },
  codex: { npm: "@ai-sdk/openai", segment: "v1" },
  gemini: { npm: "@ai-sdk/google", segment: "v1beta" },
};

export type OpenCodeProtocol = ModelRoutingProtocol | "chat";

export function openCodeProvider(base: string, protocol: OpenCodeProtocol, model: string, limits?: ModelLimits) {
  const { npm, segment } = protocol === "chat"
    ? { npm: "@ai-sdk/openai-compatible", segment: "v1" as const } : OPENCODE_PACKAGES[protocol];
  const context = limits?.contextWindow;
  const limit = context ? { context, output: limits?.maxOutput || Math.min(32000, context) } : undefined;
  return {
    npm, name: "TokenSwitch Router",
    options: { baseURL: withVersion(agentEntryBase(base), segment) },
    models: { [model]: limit ? { limit } : {} },
  };
}

export function openCodeConfig(base: string, protocol: OpenCodeProtocol, model: string, limits?: ModelLimits) {
  const provider = openCodeProvider(base, protocol, model, limits);
  return json({
    $schema: "https://opencode.ai/config.json",
    provider: { [AGENT_ACCESS_PROVIDER_ID]: {
      ...provider, options: { ...provider.options, apiKey: `{env:${AGENT_ACCESS_API_KEY_ENV}}` },
    } },
  });
}

function openCodeSpecs(): Spec[] {
  const specs: Spec[] = (["claude", "codex", "gemini"] as const).map(protocol => {
    const { npm, segment } = OPENCODE_PACKAGES[protocol];
    return { protocol, variant: npm, file: "opencode.json", language: "json", versionSegment: segment,
      notes: segment === "v1beta" ? ["v1beta"] : [], render: (baseUrl: string) => openCodeConfig(baseUrl.replace(/\/v1(?:beta)?$/, ""), protocol, AGENT_ACCESS_MODEL_PLACEHOLDER) } satisfies Spec;
  });
  return specs;
}

const PI_APIS: Array<{ api: string; protocol: ModelRoutingProtocol; segment: AgentAccessVersionSegment }> = [
  { api: "anthropic-messages", protocol: "claude", segment: "none" },
  { api: "openai-responses", protocol: "codex", segment: "v1" },
  { api: "openai-completions", protocol: "codex", segment: "v1" },
  { api: "google-generative-ai", protocol: "gemini", segment: "v1beta" },
];

function piSpecs(): Spec[] {
  const config = (baseUrl: string, api: string) => json({
    providers: {
      [AGENT_ACCESS_PROVIDER_ID]: {
        baseUrl,
        api,
        apiKey: `$${AGENT_ACCESS_API_KEY_ENV}`,
        models: [{ id: AGENT_ACCESS_MODEL_PLACEHOLDER }],
      },
    },
  });
  const specs: Spec[] = PI_APIS.map(({ api, protocol, segment }) => ({
    protocol, variant: api, file: "~/.pi/agent/models.json", language: "json", versionSegment: segment,
    // pi's anthropic-messages API appends `/v1/messages` itself. The Router
    // accepts either base form; this snippet keeps the no-suffix form.
    notes: segment === "none" ? ["noVersionPi"] : segment === "v1beta" ? ["v1beta"] : [],
    render: (baseUrl: string) => config(baseUrl, api),
  }) satisfies Spec);
  return specs;
}

const SPECS: Record<AgentKey, () => Spec[]> = {
  "claude-code": claudeCodeSpecs,
  codex: codexSpecs,
  grok: grokSpecs,
  agy: agySpecs,
  opencode: openCodeSpecs,
  pi: piSpecs,
  codebuddy: () => [{
    protocol: "codex", variant: "CodeBuddy CLI", file: null,
    language: "shell", versionSegment: "v1", notes: ["buddyChat"],
    render: base => [
      `export CODEBUDDY_BASE_URL=${JSON.stringify(base)}`,
      `export CODEBUDDY_API_KEY="${AGENT_ACCESS_API_KEY_PLACEHOLDER}"`,
      `export CODEBUDDY_MODEL="${AGENT_ACCESS_MODEL_PLACEHOLDER}"`,
    ].join("\n"),
  }],
  workbuddy: () => [{
    protocol: "codex", variant: "WorkBuddy", file: "Base URL",
    language: "text", versionSegment: "v1", notes: ["buddyChat"], render: base => base,
  }],
  // FreeHand's gateway mode (docs/gateway.md upstream): one OpenAI base with
  // `/v1`; it calls `/responses`, `/chat/completions` and `/models` under it.
  freehand: () => [{
    protocol: "codex", variant: "FreeHand gateway", file: "~/.freehand/config.json",
    language: "json", versionSegment: "v1", notes: ["freehandGateway"],
    render: base => json({
      gateway: { api_base: base, api_key_env: AGENT_ACCESS_API_KEY_ENV },
      model: AGENT_ACCESS_MODEL_PLACEHOLDER,
    }),
  }],
};

export function agentAccessSnippets(agentKey: AgentKey, apiBaseUrl: string, allowWebSearch = false): AgentAccessSnippet[] {
  const entry = agentEntryBase(apiBaseUrl);
  if (!entry) return [];
  return SPECS[agentKey]().map(({ render, notes, ...spec }) => {
    const baseUrl = withVersion(entry, spec.versionSegment);
    return {
      ...spec,
      id: `${agentKey}:${spec.variant}`,
      agentKey,
      baseUrl,
      notes: notes || [],
      code: render(baseUrl, allowWebSearch),
    };
  });
}
