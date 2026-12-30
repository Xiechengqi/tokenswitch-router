import assert from "node:assert/strict";
import test from "node:test";
import { priceDraftFromMicros, validatePriceDraft } from "./share-model-prices";
import {
  filterSupplierPrices, resolveSupplierFilter, supplierPriceRows, supplierPriceShortcut, supplierTabs,
  type PriceSupplier, type SupplierModelPrice,
} from "./supplier-model-prices";

function model(model: string, requests7d: number, status: SupplierModelPrice["status"]): SupplierModelPrice {
  return {
    model, displayName: null, requests7d, status, priceKey: null, ratesMicrosPer1m: null,
    settingRevision: null, anchorMissing: false, quotaConflict: false, suggestion: null,
  };
}
const qoder: PriceSupplier = {
  supplier: "qoder_cosy", providerType: "qoder_cosy", familyId: "family.qoder_cosy",
  listFetchedAtMs: null, listStale: false,
  models: [model("mmodel", 100, "manual"), model("z", 15, "auto"), model("B", 15, "anchored")],
};
const codebuddy: PriceSupplier = {
  ...qoder, supplier: "codebuddy_oauth", providerType: "codebuddy_oauth", familyId: "family.codebuddy_oauth",
  models: [model("cold", 0, "unpriced"), { ...model("mmodel", 2, "unpriced"), displayName: "MiniMax M3" }],
};
const groups = [qoder, codebuddy];

test("pending suppliers first, unpriced models first, then traffic and name across suppliers", () => {
  assert.deepEqual(supplierTabs(groups).map(({ group, count }) => [group.supplier, count]), [["codebuddy_oauth", 2], ["qoder_cosy", 0]]);
  const rows = supplierPriceRows(groups);
  assert.deepEqual(rows.map(({ item }) => item.model), ["mmodel", "cold", "mmodel", "B", "z"]);
  assert.deepEqual(filterSupplierPrices(rows, "", "unpriced", "  mODEL "), [rows[0]]);
  assert.deepEqual(filterSupplierPrices(rows, codebuddy.supplier, "all", "max m3"), [rows[0]]);
  assert.deepEqual(filterSupplierPrices(rows, qoder.supplier, "manual", "mmodel"), [rows[2]]);
  assert.deepEqual(filterSupplierPrices(rows, qoder.supplier, "anchored", ""), [rows[3]]);
  assert.deepEqual(filterSupplierPrices(rows, qoder.supplier, "auto", ""), [rows[4]]);
  assert.deepEqual(filterSupplierPrices(rows, qoder.supplier, "unpriced", ""), []);
  assert.deepEqual(supplierPriceRows([]), []);
});

test("supplier and pending shortcuts work separately and together", () => {
  const read = (query: string) => supplierPriceShortcut(new URLSearchParams(query));
  assert.deepEqual(read("supplier=codebuddy_oauth&status=unpriced"), { supplier: codebuddy.supplier, status: "unpriced" });
  assert.deepEqual(read("status=unpriced"), { supplier: "", status: "unpriced" });
  assert.deepEqual(read("supplier=qoder_cosy"), { supplier: qoder.supplier, status: "all" });
  assert.equal(read("section=model_prices&status=other"), null);
});

test("unknown supplier shortcuts fall back to all suppliers without dropping the status filter", () => {
  const shortcut = supplierPriceShortcut(new URLSearchParams("supplier=codex_oauth&status=unpriced"));
  assert.ok(shortcut);
  const supplier = resolveSupplierFilter(groups, shortcut.supplier);
  assert.equal(supplier, "");
  const rows = supplierPriceRows(groups);
  assert.deepEqual(filterSupplierPrices(rows, supplier, "all", ""), rows);
  assert.deepEqual(filterSupplierPrices(rows, supplier, shortcut.status, ""), [rows[0], rows[1]]);
});

test("a listed supplier with no models stays selected", () => {
  const suppliers = [{ ...qoder, models: [] }, codebuddy];
  const supplier = resolveSupplierFilter(suppliers, qoder.supplier);
  assert.equal(supplier, qoder.supplier);
  assert.deepEqual(filterSupplierPrices(supplierPriceRows(suppliers), supplier, "all", ""), []);
});

test("supplier rates allow free models and preserve optional and sub-cent rates", () => {
  const free = priceDraftFromMicros({ input: 0, output: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: null });
  assert.equal(validatePriceDraft(free).rates, undefined);
  const options = { allowFree: true };
  assert.deepEqual(validatePriceDraft(free, options).rates, {
    inputUsdPer1m: "0", outputUsdPer1m: "0", cacheReadUsdPer1m: "0", cacheWrite5mUsdPer1m: "0",
  });
  const draft = priceDraftFromMicros({ input: 1, output: 1200000, cacheRead: 0, cacheWrite5m: 350000, cacheWrite1h: 500000 });
  assert.deepEqual(validatePriceDraft(draft, options).rates, {
    inputUsdPer1m: "0.000001", outputUsdPer1m: "1.2", cacheReadUsdPer1m: "0", cacheWrite5mUsdPer1m: "0.35", cacheWrite1hUsdPer1m: "0.5",
  });
  for (const input of ["", "-1", "0.0000001"]) assert.equal(validatePriceDraft({ ...free, input }, options).rates, undefined);
  assert.equal(validatePriceDraft({ ...draft, cacheWrite1h: "0.34" }, options).errors.cacheWrite1h, "below5m");
});
