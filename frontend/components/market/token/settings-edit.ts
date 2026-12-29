// Edits to the settings draft. Free of React, so the unit tests can load it.
import type { Api, Product } from "./common";
import type { Decision, Editable } from "./settings-draft";

/** Custom sources sell under this one identifier. Never shown as a brand. */
export const CUSTOM = "router_verified";
export const DEFAULT_PPM = 100000;

export const DAY = 86_400_000;

export type Verification = Pick<Decision, "apis" | "models" | "explanation" | "expiresMs"> & { expiring: boolean };
export type Reviewed = Verification & { shareId: string; subdomain: string; status: string; listed: boolean };
export type Requested = Pick<Reviewed, "shareId" | "subdomain" | "apis" | "models"> & {
  id: string;
  seller: string;
  note: string;
  createdMs: number;
};

export function sourceRows(items: Reviewed[], requests: Requested[], decisions: Decision[]) {
  const drafted = new Set(decisions.map((d) => d.shareId));
  const saved = new Map(items.filter((v) => !drafted.has(v.shareId)).map((v) => [v.shareId, v]));
  const requested = requests.filter((r) => !drafted.has(r.shareId)).map((r) => {
    const v = saved.get(r.shareId);
    saved.delete(r.shareId);
    const renewal = v && (v.expiring || (v.status === "expired" && r.createdMs < v.expiresMs)) ? v : undefined;
    return { ...r, renewal };
  });
  return { saved: [...saved.values()], requested };
}

// Prefer the fresh lookup over an earlier list entry or seller suggestions.
export type VerificationSeed = Pick<Requested, "apis" | "models"> & { explanation?: string };
export function verificationDraft(current: Verification | null | undefined, seed: VerificationSeed | undefined, now: number) {
  return {
    scope: current ?? seed,
    explanation: current?.explanation ?? seed?.explanation ?? "",
    expiresMs: current && !current.expiring ? current.expiresMs : now + 30 * DAY,
  };
}

type Shared = Pick<Product, "model" | "priceKey" | "enabled">;
const without = <T>(map: Record<string, T> | undefined, id: string): Record<string, T> =>
  Object.fromEntries(Object.entries(map ?? {}).filter(([key]) => key !== id));

/** Whether one supplier sells a model on the same terms. Other suppliers do not count. */
export const sameOffer = (a: Product | undefined, b: Product | undefined, supplier: string) =>
  !!a &&
  !!b &&
  a.priceKey === b.priceKey &&
  a.enabled === b.enabled &&
  a.sources[supplier] === b.sources[supplier] &&
  JSON.stringify(a.apiRules?.[supplier]) === JSON.stringify(b.apiRules?.[supplier]);

/** Sells a model through one supplier. What other suppliers charge stays as it is. */
export function withOffer(
  products: Product[],
  shared: Shared,
  supplier: string,
  ppm: number | null,
  apis?: Api[],
): Product[] {
  const old = products.find((p) => p.model === shared.model);
  const next: Product = {
    ...old,
    ...shared,
    sources: { ...old?.sources, [supplier]: ppm },
    apiRules: { ...without(old?.apiRules, supplier), ...(apis ? { [supplier]: apis } : {}) },
  };
  return old ? products.map((p) => (p === old ? next : p)) : [...products, next];
}

/** Takes a model off one supplier, and drops it once nobody sells it. */
export function withoutOffer(products: Product[], model: string, supplier: string): Product[] {
  return products.flatMap((p) => {
    if (p.model !== model) return [p];
    const sources = without(p.sources, supplier);
    return Object.keys(sources).length ? [{ ...p, sources, apiRules: without(p.apiRules, supplier) }] : [];
  });
}

/** The supplier's APIs changed. A model can only keep what is left. */
export function withApis(products: Product[], supplier: string, apis: Api[]): Product[] {
  return products.map((p) => {
    const own = p.apiRules?.[supplier];
    return own ? { ...p, apiRules: { ...p.apiRules, [supplier]: own.filter((a) => apis.includes(a)) } } : p;
  });
}

export type CustomOffer = { model: string; priceKey: string; ppm: number | null };
/** Verifies one custom Share, and puts its models on sale when they are not yet. */
export function withVerified(config: Editable, decision: Decision, offers: CustomOffer[]): Editable {
  const add = (had: Api[] = []) => [...had, ...decision.apis.filter((a) => !had.includes(a))];
  let products = config.products;
  for (const { model, priceKey, ppm } of offers) {
    const old = products.find((p) => p.model === model);
    products = withOffer(products, old ?? { model, priceKey, enabled: true }, CUSTOM, ppm);
  }
  return {
    suppliers: { ...config.suppliers, [CUSTOM]: config.suppliers[CUSTOM] ?? DEFAULT_PPM },
    apiRules: { ...config.apiRules, [CUSTOM]: add(config.apiRules[CUSTOM]) },
    products: products.map((p) => {
      const own = p.apiRules?.[CUSTOM];
      return own && decision.models.includes(p.model) ? { ...p, apiRules: { ...p.apiRules, [CUSTOM]: add(own) } } : p;
    }),
    verifications: [...(config.verifications ?? []).filter((d) => d.shareId !== decision.shareId), decision],
  };
}
