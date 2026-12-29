// What a save would change. Free of React, so the unit tests can load it.
import type { Api, Words } from "./common";
import { sellerPrice } from "./pricing";
import type { Editable, SellerImpact } from "./settings-draft";

export function sellerImpactText(w: Words, impact?: SellerImpact) {
  if (!impact) return;
  const { lower, stopped } = impact;
  const count = ({ sellers, shares }: typeof stopped) => w(
    `${sellers} 位卖家的 ${shares} 个 Share`,
    `${shares} ${shares === 1 ? "Share" : "Shares"} from ${sellers} ${sellers === 1 ? "seller" : "sellers"}`,
  );
  const lines = [];
  if (lower.shares) {
    const { fromPpm, toPpm, feeBps } = lower;
    const price = fromPpm != null && toPpm != null && feeBps != null
      ? sellerPrice(fromPpm, feeBps, w) + " → " + sellerPrice(toPpm, feeBps, w)
      : "";
    lines.push(count(lower) + w(" 到手变少", " will earn less") +
      (price ? w(`（${price}）`, ` (${price})`) : "") + w("。", "."));
  }
  if (stopped.shares) {
    lines.push(count(stopped) + w(" 将不再接停售模型的订单。", " will stop taking orders for discontinued models."));
  }
  if (!lines.length) return;
  lines.push(w("10 分钟后通知他们。", "Sellers will be notified in 10 minutes."));
  return lines.join(w("", " "));
}

/** One edited value. A missing side means it was added or removed. */
export type Edit =
  | { what: "discount"; supplier?: string; from?: number | null; to?: number | null }
  | { what: "api"; supplier?: string; api: Api; on: boolean }
  | { what: "rules"; supplier: string; own: boolean }
  | { what: "status"; from?: boolean; to?: boolean }
  | { what: "priceKey"; from?: string; to: string };
export type Change = { kind: "supplier" | "model"; id: string; edits: Edit[] };

function apiEdits(before: Api[] = [], after: Api[] = [], supplier?: string): Edit[] {
  return (["messages", "responses", "chat", "gemini"] as const)
    .filter((id) => before.includes(id) !== after.includes(id))
    .map((id) => ({ what: "api", supplier, api: id, on: after.includes(id) }));
}

/** Everything a save would change, each value with what it was. */
export function diffOf(stored: Editable, next: Editable): Change[] {
  const suppliers = [...new Set([...Object.keys(stored.suppliers), ...Object.keys(next.suppliers)])].map(
    (id): Change => {
      const [from, to] = [stored.suppliers[id], next.suppliers[id]];
      return {
        kind: "supplier",
        id,
        edits: [
          ...(from === to ? [] : [{ what: "discount" as const, from, to }]),
          // Removing a supplier removes its APIs with it.
          ...(to === undefined ? [] : apiEdits(stored.apiRules[id], next.apiRules[id])),
        ],
      };
    },
  );
  const models = next.products.map((p): Change => {
    const old = stored.products.find((v) => v.model === p.model);
    const edits: Edit[] = [];
    if (old?.enabled !== p.enabled) edits.push({ what: "status", from: old?.enabled, to: p.enabled });
    if (old ? old.priceKey !== p.priceKey : p.priceKey !== p.model)
      edits.push({ what: "priceKey", from: old?.priceKey, to: p.priceKey });
    for (const id of new Set([...Object.keys(old?.sources ?? {}), ...Object.keys(p.sources)])) {
      const [from, to] = [old?.sources[id], p.sources[id]];
      if (from !== to) edits.push({ what: "discount", supplier: id, from, to });
      const [was, now] = [old?.apiRules?.[id], p.apiRules?.[id]];
      if (to === undefined || (!was && !now)) continue;
      if (was && now) edits.push(...apiEdits(was, now, id));
      else edits.push({ what: "rules", supplier: id, own: !!now });
    }
    return { kind: "model", id: p.model, edits };
  });
  const removed = stored.products
    .filter((old) => !next.products.some((p) => p.model === old.model))
    .map((old): Change => ({ kind: "model", id: old.model, edits: [{ what: "status", from: old.enabled }] }));
  return [...suppliers, ...models, ...removed].filter((c) => c.edits.length);
}
