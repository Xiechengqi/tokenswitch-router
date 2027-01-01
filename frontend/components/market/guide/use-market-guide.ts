"use client";

import * as React from "react";
import { moneyCents } from "../daily/model";
import type { Words } from "../token/common";
import { priceBadge } from "../token/pricing";
import type { GuidePlan, MarketGuideResponse } from "./compare";

export type NetworkSite = {
  name: string;
  origin: string;
  plans?: GuidePlan[];
  token: { models: number; lowestPpm: number | null } | null;
  share: { offers: number; from30: number | null } | null;
  client: { available: number; fromCents: number | null } | null;
};

type Stock = MarketGuideResponse | NetworkSite;

export function useMarketGuide(keepLast = true, enabled = true) {
  return useMarketData<MarketGuideResponse>("/v1/market-guide", keepLast, enabled);
}

export function useMarketNetwork(enabled = true) {
  return useMarketData<{ sites: NetworkSite[] }>("/v1/market-network", false, enabled);
}

function useMarketData<T>(path: string, keepLast: boolean, enabled: boolean) {
  const [state, setState] = React.useState<{ data?: T; settled: boolean; failed?: boolean }>({ settled: false });
  React.useEffect(() => {
    if (!enabled) return;
    let active = true;
    let running = false;
    let controller: AbortController | undefined;
    const load = async () => {
      if (running) return;
      running = true;
      controller = new AbortController();
      try {
        const response = await fetch(path, { cache: "no-store", signal: controller.signal });
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        const data = (await response.json()) as T;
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
  }, [path, keepLast, enabled]);
  return enabled ? state : { data: undefined, settled: false, failed: undefined };
}

export function tokenStat(guide: Stock | undefined, w: Words, where: "home" | "share" | "network" = "home") {
  const token = guide?.token;
  if (!token || ("open" in token && !token.open)) return "";
  if (!(token.models > 0)) return where === "share" ? "" : w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  const count = w(`${token.models} 个模型可用`, token.models === 1 ? "1 model available" : `${token.models} models available`);
  if (token.lowestPpm == null) return count;
  const price = priceBadge(token.lowestPpm, w);
  const discount = token.lowestPpm < 1_000_000;
  const from = w(price + "起", (discount ? "up to " : "from ") + price);
  if (where === "network") return `${count} · ${from}`;
  return where === "share" ? `${count} · ${discount ? w("最低 ", "") : ""}${from}` : `${from} · ${count}`;
}

export function shareStat(guide: Stock | undefined, w: Words, where: "home" | "network" = "home") {
  const share = guide?.share;
  if (!share || ("open" in share && !share.open)) return "";
  if (share.offers <= 0) return w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  const count = w(`${share.offers} 个可买`, share.offers === 1 ? "1 available" : `${share.offers} available`);
  if (share.from30 == null) return where === "network" ? count : "";
  const price = w(`每天 $30 额度，30 天 ${moneyCents(share.from30)} 起`, `$30 a day, 30 days from ${moneyCents(share.from30)}`);
  return where === "network" ? `${count} · ${price}` : `${price} · ${count}`;
}

export function clientStat(guide: Stock | undefined, w: Words, where: "home" | "network" = "home") {
  const client = guide?.client;
  if (!client) return "";
  if (client.available <= 0) return w("暂时没货，可设提醒", "Out of stock; you can set an alert");
  const count = w(`${client.available} 台可租`, client.available === 1 ? "1 machine rentable" : `${client.available} machines rentable`);
  if (client.fromCents == null) return where === "network" ? count : "";
  const approval = "approval" in client && client.approval ? w(" · 需卖家批准", " · seller approval needed") : "";
  const price = client.fromCents === 0
    ? where === "network" ? w("免费", "Free") : w("有免费的", "Some are free")
    : w(`${moneyCents(client.fromCents)}/月起`, `from ${moneyCents(client.fromCents)}/month`);
  return where === "network" ? `${count} · ${price}` : `${price} · ${count}${approval}`;
}
