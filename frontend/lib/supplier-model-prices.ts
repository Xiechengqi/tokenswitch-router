import { parseJson } from "./api";
import { authFetch } from "./auth";
import type { AdminModelPriceRates, ShareModelPriceRates } from "./types";

export const PRICE_STATUSES = ["unpriced", "anchored", "manual", "auto"] as const;
export type SupplierRates = Omit<AdminModelPriceRates, "cacheWrite1h"> & { cacheWrite1h: number | null };

export type PriceEntry = {
  priceKey: string;
  displayName: string;
  ratesMicrosPer1m: SupplierRates;
};

export type SupplierModelPrice = {
  model: string;
  displayName: string | null;
  status: typeof PRICE_STATUSES[number];
  priceKey: string | null;
  ratesMicrosPer1m: SupplierRates | null;
  settingRevision: number | null;
  anchorMissing: boolean;
  quotaConflict: boolean;
  requests7d: number;
  suggestion: PriceEntry | null;
};

export type PriceSupplier = {
  supplier: string;
  providerType: string | null;
  familyId: string | null;
  listFetchedAtMs: number | null;
  listStale: boolean;
  models: SupplierModelPrice[];
};

export type SupplierPriceRow = { group: PriceSupplier; item: SupplierModelPrice };
export type SupplierPriceChange =
  | { kind: "anchor"; priceKey: string }
  | { kind: "manual"; rates: ShareModelPriceRates }
  | { kind: "restore" };

const endpoint = "/v1/admin/supplier-model-prices";

export async function getSupplierModelPrices(signal?: AbortSignal) {
  return parseJson<{ revision: string; suppliers: PriceSupplier[] }>(
    await authFetch(endpoint, { cache: "no-store", signal }),
  );
}

export async function searchPriceEntries(q: string, signal: AbortSignal) {
  const params = new URLSearchParams({ q, limit: "20" });
  return parseJson<{ entries: PriceEntry[] }>(
    await authFetch(`/v1/admin/price-entries?${params}`, { cache: "no-store", signal }),
  );
}

export async function changeSupplierModelPrice({ group, item }: SupplierPriceRow, change: SupplierPriceChange) {
  const target = { supplier: group.supplier, model: item.model, expectedRevision: item.settingRevision };
  const restore = change.kind === "restore";
  if (restore && target.expectedRevision == null) throw new Error("Missing setting revision");
  return parseJson<SupplierModelPrice>(await authFetch(endpoint, {
    method: restore ? "DELETE" : "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(restore ? target : { ...target, ...change }),
  }));
}

export function supplierPriceShortcut(params: URLSearchParams) {
  const supplier = params.get("supplier") || "";
  const unpriced = params.get("status") === "unpriced";
  return supplier || unpriced ? { supplier, status: unpriced ? "unpriced" : "all" } : null;
}

export function resolveSupplierFilter(groups: PriceSupplier[], supplier: string) {
  return groups.some(group => group.supplier === supplier) ? supplier : "";
}

export function supplierTabs(groups: PriceSupplier[]) {
  return groups.map(group => ({
    group, count: group.models.filter(item => item.status === "unpriced").length,
  })).sort((a, b) => b.count - a.count || a.group.supplier.localeCompare(b.group.supplier));
}

export function supplierPriceRows(groups: PriceSupplier[]) {
  return groups.flatMap(group => group.models.map(item => ({ group, item })))
    .sort(({ item: a }, { item: b }) =>
      Number(b.status === "unpriced") - Number(a.status === "unpriced")
      || b.requests7d - a.requests7d
      || a.model.localeCompare(b.model));
}

export function filterSupplierPrices(rows: SupplierPriceRow[], supplier: string, status: string, search: string) {
  const query = search.trim().toLowerCase();
  return rows.filter(({ group, item }) =>
    (!supplier || group.supplier === supplier)
    && (status === "all" || item.status === status)
    && (!query || item.model.toLowerCase().includes(query) || item.displayName?.toLowerCase().includes(query)));
}
