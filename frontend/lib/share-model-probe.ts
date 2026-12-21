import type { ZenTestChoice, ProviderModelProbe, ShareAppProvider, ShareConnectionTestRequest } from "@/lib/types";

export function codexImageTestModelLabel(
  operation: ShareConnectionTestRequest["operation"],
  policy: NonNullable<ShareAppProvider["codexImagePolicy"]>,
  imageModel?: string,
  probe?: ProviderModelProbe,
  chatModel?: string,
) {
  if (operation === "codex_chat_image" || operation === "codex_chat_auto") {
    return chatModel ?? probe?.wireModel;
  }
  if (operation !== "codex_image_generation" && operation !== "codex_image_edit") return;
  if (policy.api === "images") return imageModel;
  if (policy.api === "images-bridge") return [policy.driver, imageModel].filter(Boolean).join(" → ");
}

export function shellQuote(value: string) {
  return `'${value.replace(/'/g, "'\"'\"'")}'`;
}

export function buildShareProbeCurl(
  baseUrl: string,
  probe: ProviderModelProbe,
  apiToken: string,
) {
  const url = `${baseUrl}${probe.path}`;
  const bearer = apiToken ? `Bearer ${apiToken}` : "Bearer <your-api-token>";
  const wantsSse = probe.stream || probe.responseMode !== "json";
  return [
    `curl ${wantsSse ? "-N " : ""}-sS -X ${shellQuote(probe.method)} \\`,
    `  ${shellQuote(url)} \\`,
    `  -H ${shellQuote(`Authorization: ${bearer}`)} \\`,
    ...(wantsSse ? [`  -H ${shellQuote("Accept: text/event-stream")} \\`] : []),
    `  -H ${shellQuote("Content-Type: application/json")} \\`,
    `  -d ${shellQuote(JSON.stringify(probe.body))}`,
  ].join("\n");
}

// Keep the exact Client payload for curl previews. Test submissions only need
// the opaque selection ID, which the Router resolves again before dispatch.
export function zenTestChoices(
  payload: { providerId: string; choices: ZenTestChoice[] },
  providerId: string,
  app: "codex" | "claude",
): ZenTestChoice[] {
  if (!providerId || payload?.providerId !== providerId || !Array.isArray(payload.choices)
    || payload.choices.length > 512) return [];
  const seen = new Set<string>();
  for (const row of payload.choices) {
    const probe = row?.probe;
    if (!probe || !/^[a-f0-9]{64}$/.test(row.id) || seen.has(row.id)
      || typeof probe.requestedModel !== "string"
      || probe.apiType !== (app === "codex" ? "openai" : "anthropic")
      || probe.responseMode !== (app === "codex" ? "responses_sse" : "anthropic_sse")
      || probe.body?.[app === "codex" ? "max_output_tokens" : "max_tokens"] !== 256
      || !/^[a-zA-Z0-9_.:/-]{1,256}$/.test(probe.requestedModel)
      || probe.requestedModel !== probe.wireModel || probe.body?.model !== probe.wireModel
      || probe.method !== "POST" || !probe.stream || probe.body?.stream !== true
      || probe.path !== (app === "codex" ? "/v1/responses" : "/v1/messages")) return [];
    seen.add(row.id);
  }
  return payload.choices;
}
