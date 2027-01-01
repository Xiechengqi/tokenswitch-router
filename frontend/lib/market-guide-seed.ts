import type { MarketGuideResponse } from "@/components/market/guide/compare";
import type { useMarketGuide } from "@/components/market/guide/use-market-guide";

declare global {
  interface Window { __routerMarketGuide?: unknown }
}

export const GUIDE_SEED_MS = 60_000;

const count = (n: unknown) => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
const price = (n: unknown) => n === null || count(n);

function validGuide(value: unknown): value is MarketGuideResponse {
  if (!value || typeof value !== "object") return false;
  const { token, share, client, families } = value as MarketGuideResponse;
  return (token === null || (typeof token?.open === "boolean" && count(token.models) && price(token.lowestPpm)))
    && (share === null || (typeof share?.open === "boolean" && count(share.offers) && price(share.from30)
      && (share.items === undefined || (Array.isArray(share.items) && share.items.every(item => typeof item?.shareId === "string")))))
    && (client === null || (count(client?.available) && price(client.fromCents) && typeof client.approval === "boolean"))
    && Array.isArray(families) && families.every(f => typeof f?.key === "string" && count(f.tokenPpm)
      && f.share && typeof f.share === "object" && Object.values(f.share).every(price));
}

export function seededMarketGuide(
  live: ReturnType<typeof useMarketGuide>,
  seed = typeof window === "undefined" ? undefined : window.__routerMarketGuide,
  elapsed = performance.now(),
) {
  if (live.data || elapsed >= GUIDE_SEED_MS || !validGuide(seed)) return live;
  // Already complete: no placeholder for a comparison that may not exist.
  return { ...live, data: seed, settled: true };
}
