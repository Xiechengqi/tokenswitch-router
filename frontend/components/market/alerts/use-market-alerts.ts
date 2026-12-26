"use client";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { authFetch } from "@/lib/auth";
import { ApiError, parseJson } from "@/lib/api";
import {
  canonicalAlertCriteria, clearAlertIntent, readAlertIntent, sameAlertCriteria,
  type AlertCriteria, type AlertMarket, type MarketAlert,
} from "./messages";

type ListResponse = { items: MarketAlert[]; limit: number };

/** What one create attempt ended with; the button turns these into words. */
export type CreateResult = "created" | "available" | "limit" | "error";

/** One consumption per page even with several buttons mounted. */
let consuming: Promise<CreateResult | void> | null = null;

async function post(market: AlertMarket, criteria: AlertCriteria): Promise<{ alert?: MarketAlert; available?: boolean }> {
  return parseJson(await authFetch("/v1/market-alerts", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ market, criteria: canonicalAlertCriteria(market, criteria) }),
  }));
}

function criteriaKey(market: AlertMarket, criteria: AlertCriteria): string {
  const entries = Object.entries(canonicalAlertCriteria(market, criteria)).sort(([x], [y]) => x.localeCompare(y));
  return JSON.stringify(Object.fromEntries(entries));
}

async function resultOf(market: AlertMarket, criteria: AlertCriteria): Promise<CreateResult> {
  try {
    const result = await post(market, criteria);
    return result.available ? "available" : "created";
  } catch (error) {
    return error instanceof ApiError && error.code === "MARKET_ALERT_LIMIT" ? "limit" : "error";
  }
}

/** List, create and cancel the signed-in user's alerts. Guests load nothing. */
export function useMarketAlerts(market: AlertMarket, options?: { onAvailable?: () => void }) {
  const { session } = useAuth();
  const authed = !!session?.authenticated;
  const [items, setItems] = React.useState<MarketAlert[]>([]);
  const [loaded, setLoaded] = React.useState(false);
  // The canonical key of the condition that turned out to be in stock, so
  // only its own button says so — not every button on the page.
  const [availableKey, setAvailableKey] = React.useState("");
  const onAvailable = options?.onAvailable;

  const refresh = React.useCallback(async () => {
    if (!authed) {
      setItems([]);
      setLoaded(false);
      return;
    }
    try {
      const data = await parseJson<ListResponse>(await authFetch("/v1/market-alerts", { cache: "no-store" }));
      setItems(Array.isArray(data.items) ? data.items.filter((item) => item.market === market) : []);
    } catch {
      /* The bell is decoration; the shop itself still works. */
    } finally {
      setLoaded(true);
    }
  }, [authed, market]);

  React.useEffect(() => {
    void refresh();
  }, [refresh]);

  const create = React.useCallback(async (criteria: AlertCriteria): Promise<CreateResult> => {
    const result = await resultOf(market, criteria);
    if (result === "available") {
      setAvailableKey(criteriaKey(market, criteria));
      // Every path that learns "in stock now" reloads the catalog the same
      // way: a click on a button, the modal's remind-me, the guest intent.
      onAvailable?.();
    }
    if (result === "created") await refresh();
    return result;
  }, [market, refresh, onAvailable]);

  const cancel = React.useCallback(async (id: string): Promise<boolean> => {
    try {
      await parseJson(await authFetch(`/v1/market-alerts/${encodeURIComponent(id)}`, { method: "DELETE" }));
    } catch {
      return false;
    }
    await refresh();
    return true;
  }, [refresh]);

  // Once signed in, create what the guest click remembered — once, then
  // clear. The outcome is visible exactly like a click's: the condition's own
  // button says "in stock now" and the catalog reloads.
  React.useEffect(() => {
    if (!authed) return;
    // Another instance may already be consuming it; still refresh when done.
    if (consuming) {
      void consuming.then(() => refresh());
      return;
    }
    const intent = readAlertIntent();
    if (!intent || intent.market !== market) return;
    const key = criteriaKey(intent.market, intent.criteria);
    consuming = (async () => {
      try {
        return await resultOf(intent.market, intent.criteria);
      } finally {
        clearAlertIntent();
      }
    })().finally(() => {
      consuming = null;
      void refresh();
    });
    void consuming.then((result) => {
      if (result === "available") {
        setAvailableKey(key);
        onAvailable?.();
      }
    });
  }, [authed, market, refresh, onAvailable]);

  const mine = React.useCallback(
    (criteria: AlertCriteria) => items.find((item) => item.status === "active" && sameAlertCriteria(market, item.criteria, criteria)),
    [items, market],
  );

  const justAvailable = React.useCallback(
    (criteria: AlertCriteria) => availableKey !== "" && availableKey === criteriaKey(market, criteria),
    [availableKey, market],
  );

  return { authed, loaded, items, create, cancel, mine, refresh, justAvailable };
}
