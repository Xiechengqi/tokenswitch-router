import assert from "node:assert/strict";
import test from "node:test";
import { priceDraftFromMicros, validatePriceDraft } from "./share-model-prices";
import {
  filterSupplierPrices, supplierPriceRows, supplierPriceShortcut, supplierTabs,
  type PriceSupplier, type SupplierModelPrice,
} from "./supplier-model-prices";

function model(model: string, requests7d: number, status: SupplierModelPrice["status"]): SupplierModelPrice {
  return {
    model, displayName: null, requests7d, status, priceKey: null, ratesMicrosPer1m: null,
    settingRevision: null, anchorMissing: false, quotaConflict: false, suggestion: null,
  };
}
const domestic: PriceSupplier = {
  supplier: "qoder_cosy@cn", site: "cn", providerType: "qoder_cosy", familyId: "family.qoder_cosy",
  listFetchedAtMs: null, listStale: false,
  models: [model("mmodel", 100, "manual"), model("z", 15, "auto"), model("B", 15, "anchored")],
};
const international: PriceSupplier = {
  ...domestic, supplier: "qoder_cosy@intl", site: "intl",
  models: [model("cold", 0, "unpriced"), { ...model("mmodel", 2, "unpriced"), displayName: "MiniMax M3" }],
};
const groups = [domestic, international];

test("pending suppliers first, unpriced models first, then traffic and name across suppliers", () => {
  assert.deepEqual(supplierTabs(groups).map(({ group, count }) => [group.site, count]), [["intl", 2], ["cn", 0]]);
  const rows = supplierPriceRows(groups);
  assert.deepEqual(rows.map(({ item }) => item.model), ["mmodel", "cold", "mmodel", "B", "z"]);
  assert.deepEqual(filterSupplierPrices(rows, "", "unpriced", "  mODEL "), [rows[0]]);
  assert.deepEqual(filterSupplierPrices(rows, international.supplier, "all", "max m3"), [rows[0]]);
  assert.deepEqual(filterSupplierPrices(rows, domestic.supplier, "manual", "mmodel"), [rows[2]]);
  assert.deepEqual(filterSupplierPrices(rows, domestic.supplier, "anchored", ""), [rows[3]]);
  assert.deepEqual(filterSupplierPrices(rows, domestic.supplier, "auto", ""), [rows[4]]);
  assert.deepEqual(filterSupplierPrices(rows, domestic.supplier, "unpriced", ""), []);
  assert.deepEqual(supplierPriceRows([]), []);
});

test("supplier and pending shortcuts work separately and together", () => {
  const read = (query: string) => supplierPriceShortcut(new URLSearchParams(query));
  assert.deepEqual(read("supplier=qoder_cosy%40intl&status=unpriced"), { supplier: international.supplier, status: "unpriced" });
  assert.deepEqual(read("status=unpriced"), { supplier: "", status: "unpriced" });
  assert.deepEqual(read("supplier=qoder_cosy@cn"), { supplier: domestic.supplier, status: "all" });
  assert.equal(read("section=model_prices&status=other"), null);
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
