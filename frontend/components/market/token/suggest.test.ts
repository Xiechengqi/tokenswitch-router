import assert from "node:assert/strict";
import test from "node:test";
import type { Price } from "./common";
import type { Editable } from "./settings-draft";
import { discountText, editDiscount } from "./pricing";
import { CUSTOM, DEFAULT_PPM } from "./settings-edit";
import { mergeSuggestions, suggestionGroups, type SuggestedSupplier } from "./suggest";

const empty: Editable = { products: [], suppliers: {}, apiRules: {} };
const price: Price = { rates: {}, longContextThreshold: null, longContextInclusive: false };
const offer = (supplier: string, ...ids: string[]): SuggestedSupplier => ({
  supplier, shares: 1, sellers: 1, apis: ["responses"], truncated: false,
  models: ids.map((model) => ({ model, shares: 1, apis: ["responses"], price })),
});
const existing: Editable = {
  suppliers: { a: 123456 },
  apiRules: { a: ["responses"] },
  products: [{ model: "m", enabled: false, priceKey: "billing", sources: { a: 60000 } }],
};

test("only new, priced offers count toward the 20-model default for each supplier", () => {
  const ids = Array.from({ length: 20 }, (_, i) => "model-" + i);
  const a = offer("a", "m", ...ids, "missing");
  a.models.at(-1)!.price = null;
  const groups = suggestionGroups(existing, [a, offer("b", ...ids, "extra"), offer(CUSTOM, "custom")]);
  assert.equal(groups.length, 2);
  assert.deepEqual([...groups[0].selected], ids);
  assert.deepEqual(groups[0].missing.map((m) => m.model), ["missing"]);
  assert.equal(groups[1].selected.size, 0);
  groups[0].selected.add("missing");
  const { count, draft } = mergeSuggestions(existing, groups);
  assert.equal(count, 20);
  assert.equal(draft!.products.length, 21);
  assert.ok(!draft!.products.some((p) => p.model === "missing"));
  assert.deepEqual(draft!.suppliers, existing.suppliers);
  assert.deepEqual(suggestionGroups(existing, [offer("a", "m")]), []);
});

test("another supplier joins the model without changing its status, billing key or existing offer", () => {
  const groups = suggestionGroups(existing, [offer("b", "m", "new")]);
  const { draft } = mergeSuggestions(existing, groups);
  assert.deepEqual(draft!.suppliers, { a: 123456, b: DEFAULT_PPM });
  assert.deepEqual(draft!.products[0], { ...existing.products[0], sources: { a: 60000, b: null }, apiRules: {} });
  assert.deepEqual(draft!.products[1], { model: "new", enabled: true, priceKey: "new", sources: { b: null }, apiRules: {} });
  assert.deepEqual(existing.products[0].sources, { a: 60000 });
});

test("existing discounts change only on valid edits for selected groups", () => {
  const groups = suggestionGroups(existing, [offer("a", "new")]);
  assert.equal(mergeSuggestions(existing, groups).draft!.suppliers.a, 123456);
  groups[0].discount = editDiscount("1。5", "折");
  assert.equal(discountText(groups[0].discount, "%"), "15");
  assert.equal(mergeSuggestions(existing, groups).draft!.suppliers.a, 150000);
  assert.equal(existing.suppliers.a, 123456);
  groups[0].discount = editDiscount("0", "%");
  assert.equal(mergeSuggestions(existing, groups).draft, undefined);
  groups[0].selected.clear();
  assert.equal(mergeSuggestions(existing, groups).draft, undefined);
});

test("the 100-model limit counts unique IDs, not additional offers", () => {
  const config = {
    ...existing,
    products: Array.from({ length: 99 }, (_, i) => ({ ...existing.products[0], model: "old-" + i })),
  };
  const groups = suggestionGroups(config, [offer("b", "old-0", "one"), offer("c", "one", "two")]);
  const over = mergeSuggestions(config, groups);
  assert.equal(over.remaining, 1);
  assert.equal(over.over, true);
  assert.equal(over.draft, undefined);
  groups[1].selected.delete("two");
  const full = mergeSuggestions(config, groups).draft!;
  assert.equal(full.products.length, 100);
  assert.deepEqual(full.products[99].sources, { b: null, c: null });
  const more = suggestionGroups(full, [offer("d", "old-0")]);
  assert.equal(mergeSuggestions(full, more).draft!.products.length, 100);
});

test("new buyer APIs do not widen older offers", () => {
  const supplier = offer("a", "new");
  supplier.apis = supplier.models[0].apis = ["chat"];
  const { draft } = mergeSuggestions(existing, suggestionGroups(existing, [supplier]));
  assert.deepEqual(draft!.apiRules.a, ["responses", "chat"]);
  assert.deepEqual(draft!.products[0].apiRules?.a, ["responses"]);
  assert.deepEqual(draft!.products[1].apiRules?.a, ["chat"]);
});
