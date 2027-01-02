import type { Api, Model, Words } from "./common";
import { actual } from "../actual-price";
import { actualCost } from "./pricing";
import { usageEstimate, type UsageView } from "./usage-view";

export const requestText = (w: Words, n: number) =>
  n.toLocaleString() + w(" 次请求", n === 1 ? " request" : " requests");

export function capabilityText(caps: Model["capabilities"], w: Words) {
  if (!caps) return "";
  const count = (n: number) => n % 1000 === 0 ? n / 1000 + "K" : n.toLocaleString();
  return [
    caps.contextWindow && w("上下文 ", "Context ") + count(caps.contextWindow),
    caps.maxOutput && w("最大输出 ", "Max output ") + count(caps.maxOutput),
    caps.inputs?.includes("image") ? w("支持图片", "Image input")
      : caps.inputs?.length === 1 && caps.inputs[0] === "text" && w("仅文本", "Text only"),
    caps.reasoning?.length && w("推理 ", "Reasoning ") + caps.reasoning.join("/"),
    caps.tools != null && (caps.tools ? w("支持工具", "Tools supported") : w("不支持工具", "No tools")),
  ].filter(Boolean).join(" · ");
}

export type OfferStatus = "ready" | "busy" | "offline" | "unpriced" | "paused";
export type ModelSort = "default" | "price" | "first";

export function offerStatus(m: Model, open: boolean): OfferStatus {
  if (!open) return "paused";
  if (!m.price || !m.quote) return "unpriced";
  if (m.available > 0) return "ready";
  return m.busy ? "busy" : "offline";
}

/** The key dialog passes only offers within the key's scope and cap. */
export function setupAlternatives(models: Model[], open: boolean, api: Api) {
  const ready = models.filter((m) => (m.api ?? "responses") === api && offerStatus(m, open) === "ready");
  return modelGroups(ready, open).slice(0, 3).map((group) => group.offers[0]);
}

export type ModelGroup = {
  model: string;
  /** Available offers first, then the selected comparison. */
  offers: [Model, ...Model[]];
  status: OfferStatus;
};

const order: OfferStatus[] = ["ready", "busy", "offline", "paused", "unpriced"];

const latency = (m: Model) => m.speed?.firstMsP50 ?? Infinity;

/** Sort by the offer shown on each card. This never changes request routing. */
export function modelGroups(rows: Model[], open: boolean, sort: ModelSort = "default", view: UsageView = { use: "coding" }): ModelGroup[] {
  const groups = new Map<string, Model[]>();
  for (const row of rows) groups.set(row.model, [...(groups.get(row.model) ?? []), row]);
  const rank = (m: Model) => order.indexOf(offerStatus(m, open));
  const cards = [...groups].map(([model, offers]) => {
    offers.sort(
      (a, b) => rank(a) - rank(b) || Number(!a.price) - Number(!b.price) ||
        (sort === "first" && latency(a) - latency(b)) || Number(actualCost(a) - actualCost(b)) || latency(a) - latency(b),
    );
    return { model, offers: offers as ModelGroup["offers"], status: offerStatus(offers[0], open) };
  });
  if (sort === "default") return cards;
  const value = (m: Model) => {
    if (sort === "first") return latency(m);
    return actual(usageEstimate(m, view)?.costUsd ?? Infinity, m.burnMilli);
  };
  return cards.map((card) => ({ card, value: value(card.offers[0]) }))
    .sort((a, b) => a.value - b.value)
    .map(({ card }) => card);
}

/** Share of the sampled minutes in the last 24 hours when the offer took requests. */
export function readyPercent(m: Model) {
  return m.sampleMinutes
    ? ((100 * (m.readyMinutes ?? m.availableMinutes - m.busyMinutes)) / m.sampleMinutes).toFixed(1) + "%"
    : "—";
}

/** `gpt-6.1-sol` reads as "GPT-6.1 Sol". Other IDs are shown as they are. */
export function modelName(id: string) {
  const word = (v: string) => v[0].toUpperCase() + v.slice(1);
  const [, version, rest] = /^gpt-(\d[\w.]*)((?:-[a-z0-9.]+)*)$/i.exec(id) ?? [];
  if (version) return ["GPT-" + version, ...rest.split("-").filter(Boolean).map(word)].join(" ");
  if (!/^(claude|gemini)(-[a-z0-9.]+)+$/i.test(id)) return id;
  // claude-opus-4-5-20251101: a short number pair is a version, a long one a date.
  return id
    .replace(/-(\d{1,2})-(\d{1,2})(?=-|$)/, "-$1.$2")
    .split("-")
    .map(word)
    .join(" ");
}

/** Short names in unlisted-model hints only. Selection and pricing keep the full regional ID. */
export function unlistedModelName(id: string) {
  const deepseek = /^deepseek-v([\d.]+)-(flash|pro)(?:-sg)?$/i.exec(id);
  return deepseek ? `DeepSeek V${deepseek[1]} ${deepseek[2].toLowerCase() === "flash" ? "Flash" : "Pro"}` : modelName(id);
}
