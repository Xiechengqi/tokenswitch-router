import type { Model } from "./common";

export type OfferStatus = "ready" | "busy" | "offline" | "unpriced" | "paused";

export function offerStatus(m: Model, open: boolean): OfferStatus {
  if (!open) return "paused";
  if (!m.price || !m.quote) return "unpriced";
  if (m.available > 0) return "ready";
  return m.busy ? "busy" : "offline";
}

export type ModelGroup = {
  model: string;
  /** What a buyer can use now first, then by price. */
  offers: [Model, ...Model[]];
  status: OfferStatus;
};

const order: OfferStatus[] = ["ready", "busy", "offline", "paused", "unpriced"];

/** One entry per model, in catalog order, led by the offer a request would use. */
export function modelGroups(rows: Model[], open: boolean): ModelGroup[] {
  const groups = new Map<string, Model[]>();
  for (const row of rows) groups.set(row.model, [...(groups.get(row.model) ?? []), row]);
  const rank = (m: Model) => order.indexOf(offerStatus(m, open));
  return [...groups].map(([model, offers]) => {
    offers.sort(
      (a, b) => rank(a) - rank(b) || Number(!a.price) - Number(!b.price) || a.coefficientPpm - b.coefficientPpm,
    );
    return { model, offers: offers as ModelGroup["offers"], status: offerStatus(offers[0], open) };
  });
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
