import type { Api, Model, Words } from "./common";
import type { ShareProviderModelPolicy } from "../../../lib/types";

// Accept the location produced by shareCardUrl, never an external lookup
// URL, an ambiguous set of query parameters or a relative API path.
export function designationId(value: string, origin: string): string | undefined {
  let id = value.trim();
  if (id.startsWith(origin + "/?")) {
    if (id.includes("#") || /[\r\n\t]/.test(id)) return;
    const params = new URL(id).searchParams;
    if (params.size !== 2 || params.get("focusKind") !== "share") return;
    id = params.get("focusId") ?? "";
  }
  return /^[a-zA-Z0-9_-]{1,128}$/.test(id) ? id : undefined;
}

/** A fixed Share serves its own model, a passthrough one what its filter lets by. */
export function serves(policy: ShareProviderModelPolicy | undefined, model: string) {
  if (!policy) return false;
  if (policy.mode === "single") return policy.upstreamModel === model;
  const filter = policy.requestFilter;
  return !filter || filter.models.includes(model) === (filter.mode === "allowlist");
}

export const apiNames = { responses: "Responses", messages: "Messages", chat: "Chat Completions", gemini: "Gemini" };
export const apiIds = Object.keys(apiNames) as Api[];
export function apiList(apis: Api[], w: Words) {
  const names = apis.map((api) => apiNames[api]);
  return w(names.join("、"), new Intl.ListFormat("en").format(names));
}

// Pool counts and the price quote always describe the same endpoint. Two
// endpoints may share a physical account, so never add their capacities.
export function offersByApi(rows: Model[], filter: Api | "") {
  const groups = new Map<string, Model[]>();
  for (const row of rows) {
    const id = JSON.stringify([row.supplier, row.model]);
    const group = groups.get(id) ?? [];
    group.push(row);
    groups.set(id, group);
  }
  return [...groups.values()].flatMap((endpoints) => {
    const preferred = filter
      ? endpoints.find((r) => (r.api ?? "responses") === filter)
      : (endpoints.find((r) => r.available > 0 && r.price) ??
        endpoints.find((r) => r.busy > 0 && r.price) ??
        endpoints[0]);
    return preferred ? [{ ...preferred, endpoints }] : [];
  });
}
export function sampleRequest(api: Api, model: string, prompt: string) {
  switch (api) {
    case "messages":
      return { model, max_tokens: 1024, messages: [{ role: "user", content: prompt }], stream: true };
    case "chat":
      return { model, messages: [{ role: "user", content: prompt }], stream: true };
    case "gemini":
      return { contents: [{ role: "user", parts: [{ text: prompt }] }] };
    default:
      return { model, input: prompt, stream: true };
  }
}
export function samplePath(api: Api, model: string) {
  switch (api) {
    case "messages":
      return "/v1/messages";
    case "chat":
      return "/v1/chat/completions";
    case "gemini":
      return "/v1beta/models/" + encodeURIComponent(model) + ":streamGenerateContent?alt=sse";
    default:
      return "/v1/responses";
  }
}
