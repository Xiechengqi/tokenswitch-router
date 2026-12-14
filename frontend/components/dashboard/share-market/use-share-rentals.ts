"use client";

import * as React from "react";
import { ApiError, getShareMarketSubscriptions } from "@/lib/api";
import type { ShareMarketSubscription } from "@/lib/types";
import { isTerminalSubscription, mergeShareMarketSubscriptionPage } from "./subscription-utils";

// Buyer history includes failed grants. The seller's attention queue uses a
// different grouping, so do not change its definition of a completed seat.
function buyerHistory(item: ShareMarketSubscription) {
  return isTerminalSubscription(item.status);
}

/** Mounted under the login-keyed market session. The existing rental-context
 * timer drives refreshes, so history does not create another polling loop. */
export function useShareRentals(enabled: boolean, revision: number) {
  const [items, setItems] = React.useState<ShareMarketSubscription[]>();
  const [total, setTotal] = React.useState<number>();
  const [cursor, setCursor] = React.useState<string>();
  const expanded = React.useRef(false);
  const cursors = React.useRef(new Set<string>());
  const request = React.useRef<AbortController | null>(null);
  const [failed, setFailed] = React.useState(false);
  const [loadingMore, setLoadingMore] = React.useState(false);
  const load = React.useCallback(async (after?: string) => {
    if (request.current && !after) return;
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    setLoadingMore(!!after);
    try {
      const page = await getShareMarketSubscriptions(controller.signal, after);
      if (controller.signal.aborted) return;
      if (!Array.isArray(page.subscriptions) || (after && page.nextCursor &&
          (page.nextCursor === after || cursors.current.has(page.nextCursor)))) throw new Error("Invalid rental page");
      if (after) {
        expanded.current = true;
        cursors.current.add(after);
      }
      // Every cursor returns a full live snapshot alongside its history slice.
      setItems(current => mergeShareMarketSubscriptionPage(current ?? [], page.subscriptions));
      if (after || !expanded.current) setCursor(page.nextCursor || undefined);
      setTotal(page.historyTotal);
      setFailed(false);
    } catch (cause) {
      if (controller.signal.aborted) return;
      if (cause instanceof ApiError && [401, 403].includes(cause.status)) {
        setItems(undefined);
        setCursor(undefined);
        expanded.current = false;
        cursors.current.clear();
      }
      setFailed(true);
    } finally {
      if (request.current === controller) {
        request.current = null;
        setLoadingMore(false);
      }
    }
  }, []);
  React.useEffect(() => () => {
    request.current?.abort();
    request.current = null;
  }, [enabled]);
  React.useEffect(() => {
    if (enabled) void load();
  }, [enabled, revision, load]);

  const history = (items ?? []).filter(buyerHistory).sort((a, b) =>
    Date.parse(b.releasedAt || b.updatedAt) - Date.parse(a.releasedAt || a.updatedAt) || b.id.localeCompare(a.id));
  const active = new Map((items ?? []).filter(item => !buyerHistory(item)).map(item => [item.shareId, item]));
  return {
    active, history, ready: !!items, failed, more: !!cursor, loadingMore,
    total: items ? Math.max(total ?? 0, history.length) : undefined,
    loadMore: () => void load(cursor), retry: () => void load(),
  };
}
