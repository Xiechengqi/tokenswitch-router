import type { DashboardResponse } from "./types";

const listKeys = ["shares", "clients", "tickerShares", "recentRequestEvents"];

function object(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function invalid(): never {
  throw new TypeError("Invalid dashboard patch");
}

export function applyDashboardPatch(previous: DashboardResponse, etag: string, patch: unknown): DashboardResponse {
  const base = etag.trim().replace(/^W\//, "").replace(/^"|"$/g, "").replace(/-gzip$/, "");
  if (!object(patch) || !base || patch.base !== base || Object.keys(patch).length !== 5) invalid();
  const { generatedAt, set, unset, lists } = patch;
  if (typeof generatedAt !== "string" || !generatedAt || !object(set) || !Array.isArray(unset) || !object(lists)) invalid();
  const keys = ["generatedAt", ...Object.keys(set), ...unset, ...Object.keys(lists)];
  if (keys.some(k => typeof k !== "string" || !k || k === "__proto__") || new Set(keys).size !== keys.length) invalid();

  const next: Record<string, unknown> = { ...previous, ...set, generatedAt };
  for (const key of unset) {
    if (!Object.hasOwn(previous, key)) invalid();
    delete next[key];
  }
  for (const [key, items] of Object.entries(lists)) {
    const source = next[key];
    if (!listKeys.includes(key) || !Array.isArray(source) || !Array.isArray(items)) invalid();
    next[key] = items.map((item: unknown) => {
      if (object(item)) return item;
      const index = Array.isArray(item) ? item[0] : item;
      if (!Number.isInteger(index) || index < 0 || index >= source.length || !object(source[index])) invalid();
      if (!Array.isArray(item)) return source[index];
      if (item.length !== 2 || !object(item[1])) invalid();
      return { ...source[index], ...item[1] };
    });
  }
  return next as DashboardResponse;
}
