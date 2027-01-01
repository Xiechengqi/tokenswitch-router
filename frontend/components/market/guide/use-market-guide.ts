"use client";

import * as React from "react";
import type { Words } from "../token/common";
import { priceBadge } from "../token/pricing";
import type { MarketGuideResponse } from "./compare";

export function useMarketGuide(keepLast = true) {
  const [state, setState] = React.useState<{ data?: MarketGuideResponse; settled: boolean; failed?: boolean }>({ settled: false });
  React.useEffect(() => {
    let active = true;
    let running = false;
    let controller: AbortController | undefined;
    const load = async () => {
      if (running) return;
      running = true;
      controller = new AbortController();
      try {
        const response = await fetch("/v1/market-guide", { cache: "no-store", signal: controller.signal });
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const data = (await response.json()) as MarketGuideResponse;
        if (active) setState({ data, settled: true });
      } catch {
        // The home guide keeps its last good numbers. Live alternatives must be current.
        if (active) setState((old) => ({ data: keepLast ? old.data : undefined, settled: true, failed: true }));
      } finally {
        running = false;
      }
    };
    const refresh = () => {
      if (!document.hidden) void load();
    };
    void load();
    const timer = window.setInterval(refresh, 30_000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      controller?.abort();
    };
  }, [keepLast]);
  return state;
}

export function tokenStat(guide: MarketGuideResponse | undefined, w: Words, where: "home" | "share" = "home") {
  const token = guide?.token;
  if (!token?.open) return "";
  if (!(token.models > 0)) return where === "share" ? "" : w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  const count = w(`${token.models} 个模型可用`, token.models === 1 ? "1 model available" : `${token.models} models available`);
  if (token.lowestPpm == null) return count;
  const price = priceBadge(token.lowestPpm, w);
  const discount = token.lowestPpm < 1_000_000;
  const from = w(price + "起", (discount ? "up to " : "from ") + price);
  return where === "share" ? `${count} · ${discount ? w("最低 ", "") : ""}${from}` : `${from} · ${count}`;
}
