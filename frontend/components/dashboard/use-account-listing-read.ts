"use client";

import * as React from "react";
import { keptAfterFailure } from "@/lib/account-market-records";
import { CLIENT_MARKET_POLL_MS } from "./client-market/host-utils";

/** Current Client rentals, their history and legacy seats refresh independently.
 * The last answer stays while another page loads and after a failed refresh. */
export function useAccountListingRead<T>(load: ((signal: AbortSignal) => Promise<T>) | null) {
  const [read, set] = React.useState<{ data?: T; error?: boolean }>({});
  const [version, retry] = React.useReducer(n => n + 1, 0);
  React.useEffect(() => {
    if (!load) return;
    const controller = new AbortController();
    const { signal } = controller;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      try {
        const data = await load(signal);
        if (!signal.aborted) set({ data });
      } catch (cause) {
        if (!signal.aborted) set((old) => ({ data: keptAfterFailure(old.data, cause), error: true }));
      } finally {
        if (!signal.aborted) timer = setTimeout(refresh, CLIENT_MARKET_POLL_MS);
      }
    };
    void refresh();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [load, version]);
  return { ...read, retry };
}
