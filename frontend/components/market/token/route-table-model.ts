// The routing table of one model, without React.
import type { ShareUpstreamProvider } from "@/lib/types";
import type { Api } from "./common";
import type { Names } from "./route-model";

type Stop = {
  state: "ready" | "busy" | "cooldown" | "excluded";
  reason: string | null;
  /** What `reason` comes from, such as a limit reported by the upstream. */
  detail?: string | null;
  until: number | null;
};
export type RouteTableRow = Stop & {
  trialTodayUnits?: string;
  share: string;
  /** Place among all Shares of the model, whoever owns them. */
  rank: number;
  /** A new conversation goes here. */
  next: boolean;
  supplier: string | null;
  ppm: number | null;
  /** Set while this seller's reports run well above the Router's count. */
  burnMilli?: number | null;
  active: number;
  capacity: number | null;
  apis: Api[];
  /** The APIs in another state than the row. */
  differ: (Stop & { api: Api })[];
  account: string | null;
  quota: ShareUpstreamProvider["quota"] | null;
  succeeded: number;
  failed: number;
  cooldowns: { count: number; lastMs: number | null; reason: string | null };
};
export type RouteTable = {
  model: string;
  shares: RouteTableRow[];
  /** Counted over all sellers. */
  total: number;
  ready: number;
  lowestPpm: number | null;
  manual: boolean;
  revision: number;
  updatedMs: number | null;
  /** The site owner's order replaces the seller's. */
  bySite: boolean;
};
export type RouteTablesData = {
  models: RouteTable[];
  /** Models on sale that no Share is listed for. Only for the Router owner. */
  unlisted?: string[];
  names: Names;
  nowMs: number;
};

export function moved<T>(list: T[], from: number, to: number) {
  const out = [...list];
  out.splice(to, 0, ...out.splice(from, 1));
  return out;
}

/** The table as it will look once the server has the new order: the same places,
 * taken by the Shares in their new order. An empty order waits for the server. */
export function tableOrder(table: RouteTable, shares: string[]): RouteTable {
  if (!shares.length) return table;
  const rows = new Map(table.shares.map((x) => [x.share, x]));
  const ranks = table.shares.map((x) => x.rank);
  const list = shares.flatMap((id) => rows.get(id) ?? []);
  if (list.length !== table.shares.length) return table;
  return { ...table, manual: true, shares: list.map((x, i) => ({ ...x, rank: ranks[i], next: false })) };
}

/** What one line can say about a model: who serves the next conversation, where
 * the seller stands among others, or what stops it. */
export type ModelStatus =
  | { kind: "next"; row: RouteTableRow }
  | { kind: "place"; row: RouteTableRow }
  /** `row`: the Share expected back first, if any is. */
  | { kind: "stopped"; all: boolean; back: boolean; row?: RouteTableRow };

export function modelStatus({ shares, ready }: RouteTable, own: boolean, now: number): ModelStatus {
  const row = shares.find((x) => x.next) ?? shares.find((x) => x.state === "ready");
  if (row) return { kind: own && !row.next ? "place" : "next", row };
  const due = (x: RouteTableRow) => (x.until && x.until > now ? x.until : Infinity);
  const first = [...shares].sort((a, b) => due(a) - due(b) || Number(b.state === "busy") - Number(a.state === "busy"))[0];
  return { kind: "stopped", all: !ready, back: !!first && (due(first) < Infinity || first.state === "busy"), row: first };
}

export const cooldownsOf = (table: RouteTable) => table.shares.reduce((n, x) => n + x.cooldowns.count, 0);
