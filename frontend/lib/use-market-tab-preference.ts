"use client";

import { usePersistentState } from "@/lib/use-persistent-state";

type Market = "client" | "share" | "voucher";
type MarketTab = "catalog" | "selling" | "audit";

/** Each market remembers its top-level tab. The page still checks access. */
export function useMarketTabPreference(market: Market) {
  const [stored, remember, hydrated] = usePersistentState<MarketTab | null>(
    `tokenswitch_router_${market}_market_tab_v1`,
    null,
  );
  const remembered = stored === "catalog" || stored === "selling" || stored === "audit" ? stored : null;
  return { remembered, remember, hydrated };
}

// Only the selection is stored. Rental data always comes from the current session.
export function useCatalogMinePreference(market: "share" | "client", actor?: string) {
  const [stored, remember, hydrated] = usePersistentState<boolean>(
    `tokenswitch_router_${market}_catalog_mine_v1:${actor || "guest"}`,
    false,
  );
  return [stored === true, remember, hydrated] as const;
}
