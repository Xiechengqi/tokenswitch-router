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
