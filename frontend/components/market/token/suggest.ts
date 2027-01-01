import type { Api, Price, Words } from "./common";
import { unlistedModelName } from "./model-groups";
import type { DiscountDraft } from "./pricing";
import type { Editable } from "./settings-draft";
import { CUSTOM, DEFAULT_PPM, withOffer } from "./settings-edit";

type SuggestedModel = { model: string; shares: number; apis: Api[]; price: Price | null; requests7d: number | null };
export type SuggestedSupplier = {
  supplier: string;
  shares: number;
  sellers: number;
  apis: Api[];
  models: SuggestedModel[];
  truncated: boolean;
};
export type Suggestions = {
  suppliers: SuggestedSupplier[];
  revision: number;
  custom: number;
  pendingCatalogs: number;
  skipped: Record<string, number>;
};

/** Count model IDs, not offers. A second supplier can answer the same unlisted model. */
export function unlistedSummary(w: Words, config: Editable, suppliers: SuggestedSupplier[]) {
  const listed = new Set(config.products.map((p) => p.model));
  const counts = new Map<string, number>();
  let known = true;
  let total = 0;
  for (const group of suppliers) {
    if (group.supplier === CUSTOM) continue;
    for (const { model, requests7d } of group.models) {
      if (listed.has(model)) continue;
      if (requests7d == null) known = false;
      total += requests7d ?? 0;
      counts.set(model, (counts.get(model) ?? 0) + (requests7d ?? 0));
    }
  }
  if (!counts.size) return;
  const n = counts.size;
  const limited = suppliers.some((g) => g.supplier !== CUSTOM && g.truncated);
  const intro = w(
    `${limited ? "在本次建议中，" : ""}在线 Share 还能答 ${n} 个没上架的模型`,
    `${limited ? "In these suggestions, online" : "Online"} Shares support ${n} unlisted ${n === 1 ? "model" : "models"}`,
  );
  if (!known || !total) return intro + w("。", ".");
  const [id, most] = [...counts].reduce((a, b) => b[1] > a[1] ? b : a);
  const name = unlistedModelName(id);
  const replies = total.toLocaleString("en-US");
  const top = most.toLocaleString("en-US");
  return intro + w(
    `，近 7 天共 ${replies} 次，最多的是 ${name}（${top} 次）。`,
    `. They handled ${replies} ${total === 1 ? "request" : "requests"} in the last 7 days. ${name} led with ${top}.`,
  );
}

export function suggestionGroups(config: Editable, suppliers: SuggestedSupplier[]) {
  const existing = new Map(config.products.map((p) => [p.model, p.sources]));
  return suppliers.flatMap((group) => {
    const id = group.supplier;
    if (id === CUSTOM) return [];
    const rows = group.models.filter((m) => !Object.hasOwn(existing.get(m.model) ?? {}, id));
    if (!rows.length && !group.truncated) return [];
    const models = rows.filter((m) => m.price);
    return [{
      ...group,
      models,
      missing: rows.filter((m) => !m.price),
      selected: new Set(models.length <= 20 ? models.map((m) => m.model) : []),
      discount: { ppm: config.suppliers[id] ?? DEFAULT_PPM } as DiscountDraft,
    }];
  });
}
export type Group = ReturnType<typeof suggestionGroups>[number];

/** Only new model IDs use slots, even when several suppliers sell them. */
export function mergeSuggestions(config: Editable, groups: Group[]) {
  const suppliers = { ...config.suppliers };
  const apiRules = { ...config.apiRules };
  const ids = new Set(config.products.map((p) => p.model));
  let products = config.products;
  let count = 0;
  let invalid = false;
  for (const { supplier, models, selected, discount } of groups) {
    const picked = models.filter((m) => m.price && selected.has(m.model));
    if (!picked.length) continue;
    const { ppm } = discount;
    if (!ppm) invalid = true;
    else suppliers[supplier] = ppm;
    const prior = apiRules[supplier] ?? [];
    const accepted = new Set(prior);
    for (const { apis } of picked) {
      if (!apis.some((a) => prior.includes(a))) apis.forEach((a) => accepted.add(a));
    }
    // Enabling an API for a new offer must not open it on existing models.
    if (supplier in config.suppliers && accepted.size > prior.length) {
      products = products.map((p) => supplier in p.sources && !p.apiRules?.[supplier]
        ? { ...p, apiRules: { ...p.apiRules, [supplier]: prior } }
        : p);
    }
    apiRules[supplier] = [...accepted];
    for (const { model, apis } of picked) {
      count++;
      ids.add(model);
      if (ids.size > 100) continue;
      const old = products.find((p) => p.model === model);
      const own = apis.filter((a) => accepted.has(a));
      products = withOffer(products, old ?? { model, priceKey: model, enabled: true }, supplier, null,
        own.length === accepted.size ? undefined : own);
    }
  }
  const over = ids.size > 100;
  const tooManySuppliers = Object.keys(suppliers).length > 50;
  const draft = count && !over && !tooManySuppliers && !invalid ? { products, suppliers, apiRules } : undefined;
  return { count, over, tooManySuppliers, remaining: 100 - config.products.length, draft };
}
