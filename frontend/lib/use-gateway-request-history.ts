"use client";

import * as React from "react";
import { getGatewayRequestHistory } from "@/lib/api";
import type { AgentKey, GatewayRequestPage } from "@/lib/types";

export type RequestFilters = {
  range: "15m" | "24h" | "7d";
  tool: "all" | "unknown" | AgentKey;
  trouble: boolean;
};

export const LIVE_REQUESTS: RequestFilters = { range: "15m", tool: "all", trouble: false };

type LoadState = "idle" | "refreshing" | "loadingMore" | "moreFailed";
const unavailable: GatewayRequestPage = { available: false, events: [], next: null, oldestAt: null };

function snapshot(page: GatewayRequestPage | null, state: LoadState) {
  return { page, state, loading: state === "refreshing" || state === "loadingMore" };
}

// One snapshot per viewer and filter selection. No timer and no merging with
// live traffic, even when a poll arrives in the middle of a page request.
export function gatewayRequestHistory({ range, tool, trouble }: RequestFilters, fetchPage = getGatewayRequestHistory) {
  const listeners = new Set<() => void>();
  let current = snapshot(null, range === "15m" ? "idle" : "refreshing");
  let active: AbortController | undefined;
  const update = (page: GatewayRequestPage | null, state: LoadState) => {
    current = snapshot(page, state);
    listeners.forEach(notify => notify());
  };
  const load = async (previous?: GatewayRequestPage) => {
    if (range === "15m") return;
    active?.abort();
    const request = new AbortController();
    active = request;
    const search = new URLSearchParams({ range });
    if (tool !== "all") search.set("tool", tool);
    if (trouble) search.set("trouble", "1");
    if (previous?.next) search.set("before", previous.next);
    // A refresh keeps the list mounted, but only a cursor request appends to it.
    update(current.page, previous ? "loadingMore" : "refreshing");
    const result = await fetchPage(search, request.signal).catch(() => unavailable);
    if (request.signal.aborted) return;
    if (!result?.available || !Array.isArray(result.events) || (!previous && (!result.summary || !result.tools))) {
      if (previous) update(previous, "moreFailed");
      else update(unavailable, "idle");
      return;
    }
    // Only page one carries the summary and the unfiltered tool counts.
    update(previous ? { ...previous, events: [...previous.events, ...result.events], next: result.next } : result, "idle");
  };
  return {
    snapshot: () => current,
    subscribe(notify: () => void) {
      listeners.add(notify);
      return () => { listeners.delete(notify); };
    },
    cancel: () => active?.abort(),
    refresh: () => load(),
    more: () => !current.loading && current.page?.next ? load(current.page) : undefined,
  };
}

type RangeTools = { viewerKey: string; range: RequestFilters["range"]; tools: GatewayRequestPage["tools"] };

// Tool counts cover the whole range. Rows, summary and cursor belong to one filter selection.
export function historyRangeTools(previous: RangeTools | undefined, current: RangeTools) {
  if (previous && previous.viewerKey === current.viewerKey && previous.range === current.range &&
    (!current.tools || previous.tools === current.tools)) return previous;
  return current;
}

export function useGatewayRequestHistory(viewerKey: string, { range, tool, trouble }: RequestFilters) {
  const history = React.useMemo(() => gatewayRequestHistory({ range, tool, trouble }), [viewerKey, range, tool, trouble]);
  const snapshot = React.useSyncExternalStore(history.subscribe, history.snapshot, history.snapshot);
  const [previous, setPrevious] = React.useState<RangeTools>();
  const counts = historyRangeTools(previous, { viewerKey, range, tools: snapshot.page?.tools });
  React.useEffect(() => { setPrevious(counts); }, [counts]);
  React.useEffect(() => {
    void history.refresh();
    return history.cancel;
  }, [history]);
  return { ...snapshot, tools: counts.tools, refresh: history.refresh, more: history.more };
}
