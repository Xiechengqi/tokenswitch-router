import type { Api, Price } from "./common";
import type { DiscountDraft } from "./pricing";
import type { Editable } from "./settings-draft";
import { CUSTOM, DEFAULT_PPM, withOffer } from "./settings-edit";

type SuggestedModel = { model: string; shares: number; apis: Api[]; price: Price | null };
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
