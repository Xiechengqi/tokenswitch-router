import type { ProviderModelProbe, ShareAppProvider, ShareConnectionTestRequest } from "@/lib/types";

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
