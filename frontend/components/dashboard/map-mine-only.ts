"use client";

import * as React from "react";
import { mapMineOnlyKey } from "@/components/dashboard/home-map-state";
import { getMyDashboardRequests } from "@/lib/api";
import type { RecentRequestEvent } from "@/lib/types";

function readStored(key: string) {
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

/**
 * The map's "only my requests" switch for the signed-in account. Off when
 * signed out. Read after mount (the page is statically exported) and keyed by
 * account, so switching accounts never carries one account's choice into
 * another's storage.
 */
export function useMapMineOnly(accountId: string | null) {
  const key = accountId ? mapMineOnlyKey(accountId) : null;
  const [stored, setStored] = React.useState<{ key: string | null; on: boolean }>({ key: null, on: false });
  React.useEffect(() => {
    setStored({ key, on: key ? readStored(key) : false });
  }, [key]);
  const on = !!key && stored.key === key && stored.on;
  const set = React.useCallback((next: boolean) => {
    if (!key) return;
    setStored({ key, on: next });
    try {
      if (next) window.localStorage.setItem(key, "1");
      else window.localStorage.removeItem(key);
    } catch {
      // Storage can be unavailable; the choice still applies to this page.
    }
  }, [key]);
  return [on, set] as const;
}

/** At most one "my requests" call per this interval, however often the dashboard refreshes. */
const MY_REQUESTS_MIN_INTERVAL_MS = 10_000;

/**
 * The account's own latest requests while `enabled`, refetched with the
 * dashboard (`refreshKey`) but no more often than every 10 seconds. `events`
 * is `null` until the first answer for this account, so the ticker never
 * flashes an empty state while loading; `failed` reports the latest attempt.
 */
export function useMyMapRequests(accountId: string | null, enabled: boolean, refreshKey: string | undefined) {
  const [result, setResult] = React.useState<{ accountId: string; events: RecentRequestEvent[] | null; failed: boolean } | null>(null);
  const lastFetch = React.useRef<{ accountId: string; at: number } | null>(null);
  React.useEffect(() => {
    if (!enabled || !accountId) {
      lastFetch.current = null;
      return;
    }
    const previous = lastFetch.current;
    if (previous?.accountId === accountId && Date.now() - previous.at < MY_REQUESTS_MIN_INTERVAL_MS) return;
    lastFetch.current = { accountId, at: Date.now() };
    const controller = new AbortController();
    let settled = false;
    getMyDashboardRequests(controller.signal)
      .then((events) => {
        settled = true;
        if (!controller.signal.aborted) setResult({ accountId, events, failed: false });
      })
      .catch(() => {
        settled = true;
        if (controller.signal.aborted) return;
        // Keep the last list; the next refresh retries.
        setResult((current) => ({
          accountId,
          events: current?.accountId === accountId ? current.events : null,
          failed: true,
        }));
      });
    return () => {
      controller.abort();
      // A call cut off before answering must not hold back the next refresh.
      if (!settled && lastFetch.current?.accountId === accountId) lastFetch.current = null;
    };
  }, [accountId, enabled, refreshKey]);
  const current = enabled && accountId && result?.accountId === accountId ? result : null;
  return { events: current?.events ?? null, failed: !!current?.failed };
}
