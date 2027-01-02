import type { Api } from "../components/market/token/common";
import { setupSteps, openCodeProtocol, type Tool } from "../components/market/token/setup";
import type { ModelLimits } from "./share-catalog";
import { agentEntryBase, openCodeProvider } from "./agent-access";
import type { AppLocale } from "./i18n";

export type ImportSource = "token" | "gateway" | { shareName: string };
export type AppImportOptions = {
  source: ImportSource;
  tool: Tool;
  baseUrl: string;
  apiKey: string;
  model: string;
  sampleModel?: string | null;
  apis?: readonly Api[];
  api?: Api;
  limits?: ModelLimits;
  responsesWebsocket?: boolean;
  allowWebSearch?: boolean;
};

// Both desktop apps register their two-word name as a lowercase URL scheme.
function desktopApp(brand: string, product: string, site?: string) {
  const scheme = (brand + product).toLowerCase();
  return { name: brand + " " + product, scheme, site: site ?? `https://${scheme}.io` };
}
const switchApp = desktopApp("CC", "Switch");
const cherryApp = desktopApp("Cherry", "Studio", "https://www.cherry-ai.com");

export function importTarget({ tool, apiKey, baseUrl, model, sampleModel, apis }: AppImportOptions) {
  if (!apiKey?.trim() || /[•…*]|^<.*>$/.test(apiKey) || !baseUrl || tool === "curl") return;
  if ((tool === "codex" || tool === "opencode") && !model.trim() && !sampleModel?.trim()) return;
  if (tool === "other") return apis?.length ? cherryApp : undefined;
  return switchApp;
}

function base64(text: string) {
  return btoa(Array.from(new TextEncoder().encode(text), b => String.fromCharCode(b)).join(""));
}

// Evaluated by the desktop app. The key stays a placeholder in the script.
const usageScript = `({
  request: {url: "{{baseUrl}}/usage", method: "GET", headers: {Authorization: "Bearer {{apiKey}}"}},
  extractor: function (r) {
    if (!r || typeof r.isValid !== "boolean" || !Number.isFinite(r.remaining) || r.remaining < 0 ||
        r.unit !== "USD" || r.planName !== "TokenSwitch") return {isValid: false};
    return {isValid: r.isValid, remaining: r.remaining, unit: r.unit, planName: r.planName};
  }
})`;

/** Contains a full credential. Call only from a user gesture and discard after dispatch. */
export function appImportLink(options: AppImportOptions, homepage: string, locale: AppLocale) {
  const target = importTarget(options);
  if (!target) return;
  const { source, tool, apiKey, apis = [], responsesWebsocket, allowWebSearch } = options;
  const baseUrl = agentEntryBase(options.baseUrl).replace(/\/v1(?:beta)?$/i, "");
  const name = source === "token" ? "TokenSwitch"
    : source === "gateway" ? (locale === "zh-CN" ? "TokenSwitch 网关" : "TokenSwitch Gateway")
    : "TokenSwitch · " + source.shareName;

  if (tool === "other") {
    const type = apis.includes("chat") ? "openai" : apis.includes("responses") ? "openai-response"
      : apis.includes("messages") ? "anthropic" : "gemini";
    // Older Cherry Studio releases rewrite quotes and parentheses before parsing JSON.
    const provider = { id: "tokenswitch-" + new URL(baseUrl).host, name: name.replace(/['"()]/g, ""), baseUrl, apiKey, type };
    const params = new URLSearchParams({ v: "1", encoding: "base64", data: base64(JSON.stringify(provider)) });
    return `${target.scheme}://providers/api-keys?${params}`;
  }

  const model = options.model.trim() || ((tool === "codex" || tool === "opencode") && options.sampleModel?.trim());
  const provider = tool === "opencode" && model
    ? openCodeProvider(baseUrl, openCodeProtocol(options.api ?? apis[0] ?? "responses"), model, options.limits) : undefined;
  const endpoint = provider?.options.baseURL ?? (tool === "codex" ? baseUrl + "/v1" : baseUrl);
  const apiFormat = tool === "codex" ? "openai_responses" : tool === "gemini" ? "gemini_native" : "anthropic";
  const params = new URLSearchParams({ resource: "provider", app: tool, name, homepage, endpoint, apiKey, apiFormat });
  if (provider) {
    params.delete("apiFormat");
    params.set("config", base64(JSON.stringify({ ...provider, name })));
    params.set("configFormat", "json");
  }
  if (model) {
    params.set("model", model);
    if (tool === "claude") {
      params.set("haikuModel", model);
      if (!/^claude/i.test(model)) {
        for (const alias of ["sonnetModel", "opusModel", "fableModel"]) params.set(alias, model);
      }
    } else if (tool === "codex") {
      const [config] = setupSteps("codex", {
        baseUrl, model, key: "", api: "responses", share: source !== "token", responsesWebsocket, allowWebSearch,
      });
      params.set("config", base64(config.code.replace(/^env_key = .*\n?/m, "").trimEnd()));
      params.set("configFormat", "toml");
    }
  }
  if (source === "token") {
    params.set("usageScript", base64(usageScript));
    params.set("usageEnabled", "true");
    params.set("usageAutoInterval", "30");
  }
  return `${target.scheme}://v1/import?${params}`;
}
