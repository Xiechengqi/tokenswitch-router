// What the routing panel draws, without React: how traffic flows from models
// through suppliers to Shares, and what one hop of a request is doing.
import type { Api } from "./common";

export type Candidate = {
  share: string;
  supplier?: string | null;
  ppm?: number | null;
  state: "chosen" | "ready" | "busy" | "cooldown" | "price" | "tried" | "blocked" | "seller" | "excluded" | "reach";
  reason?: string | null;
  until?: number | null;
  active: number;
  modelActive: number;
  capacity?: number | null;
  sticky: boolean;
  /** One of the few accounts this buyer is normally spread over. */
  member?: boolean;
};
export type Hop = {
  id: string;
  position: number;
  shareId: string;
  supplier: string | null;
  startedMs: number;
  headMs: number | null;
  outputMs: number | null;
  finishedMs: number | null;
  result: string | null;
  effect: string | null;
  http: number | null;
  retrySafe: number | null;
  why: string | null;
  ppm: number | null;
  waitedMs: number | null;
  offered: number | null;
};
export type RouteItem = {
  id: string;
  atMs: number;
  model: string;
  api: Api;
  buyer: string;
  keyId: string;
  status: string;
  reason: string | null;
  attempts: Hop[];
  paidUnits?: string;
  completedMs?: number | null;
  /** Refusals only: the same one within a minute is one row. */
  requests?: number;
  /** How many Shares were in each `state:reason`. */
  obstacles?: Record<string, number>;
};
export type Names = Record<string, string>;
export type RoutePage = { items: RouteItem[]; hasMore: boolean; names: Names; nowMs: number };
export type Flow = {
  model: string;
  supplier: string | null;
  shareId: string;
  attempts: number;
  failed: number;
  active: number;
  firstMs: number | null;
};
export type SupplyRow = { model: string; api: Api; shares: Candidate[] };
export type Overview = {
  stats: {
    orders: number;
    active: number;
    judged: number;
    succeeded: number;
    switched: number;
    rescued: number;
    refused: number;
  };
  flows: Flow[];
  refused: Record<string, number>;
  supply: SupplyRow[];
  /** Models on sale that no Share is listed for. */
  unlisted: string[];
  names: Names;
  nowMs: number;
};
export type Decision = {
  atMs: number;
  attemptId: string | null;
  position: number;
  reason: string | null;
  requests: number;
  candidates: Candidate[];
  /** A keyed digest of the conversation, when the caller named one. */
  session?: string | null;
};
export type RouteDetail = { decisions: Decision[]; names: Names; nowMs: number };

/** No answer for this long is worth a look, even for slow reasoning. */
export const SILENT_MS = 30_000;

export type HopState = {
  /** `waiting`: sent, nothing back yet. `answering`: the upstream has replied. */
  kind: "waiting" | "answering" | "done" | "neutral" | "failed";
  silent: boolean;
  /** Time so far while waiting, else until the first output. */
  ms: number | null;
};
export function hopState(hop: Hop, now: number): HopState {
  const first = hop.outputMs == null ? null : Math.max(0, hop.outputMs - hop.startedMs);
  if (hop.finishedMs == null) {
    if (hop.headMs != null || first != null) return { kind: "answering", silent: false, ms: first };
    const ms = Math.max(0, now - hop.startedMs);
    return { kind: "waiting", silent: ms > SILENT_MS, ms };
  }
  if (hop.effect === "success") return { kind: "done", silent: false, ms: first };
  // Nothing here speaks against the Share, such as a buyer who left.
  if (!hop.effect || hop.effect === "neutral" || hop.effect === "verifying")
    return { kind: "neutral", silent: false, ms: first };
  return { kind: "failed", silent: false, ms: null };
}

export type FlowKind = "model" | "supplier" | "share";
export type FlowNode = {
  kind: FlowKind;
  /** Empty for the rest, folded together. */
  id: string;
  y: number;
  height: number;
  attempts: number;
  failed: number;
  active: number;
  refused: number;
  /** How many were folded into this one. */
  folded: number;
};
export type FlowLink = {
  from: number;
  to: number;
  /** Center lines on both sides. */
  y0: number;
  y1: number;
  width: number;
  /** Part of the width that failed, drawn at the lower edge. */
  failedWidth: number;
  attempts: number;
  failed: number;
  active: number;
};
export const MOST_NODES = 8;
const NODE = 44;
const GAP = 8;
const FLOW = 260;

/** Three columns with nodes as tall as their traffic, and the bands between. */
export function flowLayout(flows: Flow[], refused: Record<string, number>) {
  const tally = (pick: (f: Flow) => string) => {
    const totals = new Map<string, number>();
    for (const f of flows) totals.set(pick(f), (totals.get(pick(f)) ?? 0) + f.attempts);
    return totals;
  };
  const supplierOf = (f: Flow) => f.supplier ?? "";
  const models = tally((f) => f.model);
  // A model that only ever refused still belongs in the picture.
  for (const [model, n] of Object.entries(refused)) if (n && !models.has(model)) models.set(model, 0);
  const busiest = (totals: Map<string, number>, extra: (id: string) => number = () => 0) =>
    [...totals.keys()].sort((a, b) => totals.get(b)! + extra(b) - totals.get(a)! - extra(a) || a.localeCompare(b));
  const keep = (ids: string[]) => (ids.length > MOST_NODES ? ids.slice(0, MOST_NODES - 1) : ids);

  const orders: Record<FlowKind, string[]> = {
    model: keep(busiest(models, (id) => refused[id] ?? 0)),
    supplier: keep(busiest(tally(supplierOf)).filter(Boolean)),
    share: keep(busiest(tally((f) => f.shareId))),
  };
  // Shares stand next to their supplier, so that bands rarely cross.
  const home = new Map(flows.map((f) => [f.shareId, orders.supplier.indexOf(supplierOf(f))]));
  const rank = (id: string) => ((home.get(id) ?? -1) + orders.supplier.length + 1) % (orders.supplier.length + 1);
  orders.share = orders.share
    .map((id, i) => ({ id, i }))
    .sort((a, b) => rank(a.id) - rank(b.id) || a.i - b.i)
    .map((x) => x.id);

  const ids: Record<FlowKind, (f: Flow) => string> = {
    model: (f) => f.model,
    supplier: supplierOf,
    share: (f) => f.shareId,
  };
  const total = flows.reduce((n, f) => n + f.attempts, 0);
  const scale = total ? FLOW / total : 0;
  const nodes: FlowNode[] = [];
  const index = new Map<string, number>();
  const column = (kind: FlowKind) => {
    const all = new Set(flows.map(ids[kind]));
    if (kind === "model") for (const id of models.keys()) all.add(id);
    const folded = [...all].filter((id) => !orders[kind].includes(id));
    for (const id of [...orders[kind], ...(folded.length ? [""] : [])]) {
      const own = flows.filter((f) => (id ? ids[kind](f) === id : folded.includes(ids[kind](f))));
      const sum = (key: "attempts" | "failed" | "active") => own.reduce((n, f) => n + f[key], 0);
      const attempts = sum("attempts");
      index.set(kind + ":" + id, nodes.length);
      nodes.push({
        kind,
        id,
        y: 0,
        height: Math.max(NODE, attempts * scale),
        attempts,
        failed: sum("failed"),
        active: sum("active"),
        refused: kind !== "model" ? 0 : (id ? [id] : folded).reduce((n, model) => n + (refused[model] ?? 0), 0),
        folded: id ? 0 : folded.length,
      });
    }
  };
  (["model", "supplier", "share"] as const).forEach(column);
  const tall = (kind: FlowKind) => nodes.filter((n) => n.kind === kind).reduce((h, n) => h + n.height + GAP, -GAP);
  const height = Math.max(0, tall("model"), tall("supplier"), tall("share"));
  for (const kind of ["model", "supplier", "share"] as const) {
    let y = (height - tall(kind)) / 2;
    for (const n of nodes) {
      if (n.kind !== kind) continue;
      n.y = y;
      y += n.height + GAP;
    }
  }

  const links: FlowLink[] = [];
  const connect = (a: FlowKind, b: FlowKind) => {
    const at = (kind: FlowKind, f: Flow) => index.get(kind + ":" + ids[kind](f)) ?? index.get(kind + ":")!;
    const merged = new Map<string, FlowLink>();
    for (const f of flows) {
      const [from, to] = [at(a, f), at(b, f)];
      const key = from + ">" + to;
      const link = merged.get(key) ?? {
        from,
        to,
        y0: 0,
        y1: 0,
        width: 0,
        failedWidth: 0,
        attempts: 0,
        failed: 0,
        active: 0,
      };
      link.attempts += f.attempts;
      link.failed += f.failed;
      link.active += f.active;
      merged.set(key, link);
    }
    const own = [...merged.values()].sort((x, y) => x.from - y.from || x.to - y.to);
    // A thin band stays visible; a node is always tall enough for its bands.
    for (const l of own) {
      l.width = l.attempts * scale;
      l.failedWidth = l.width * (l.failed / l.attempts);
    }
    const stack = (side: "from" | "to", y: "y0" | "y1") => {
      const used = new Map<number, number>();
      for (const l of own) used.set(l[side], (used.get(l[side]) ?? 0) + l.width);
      const next = new Map(
        [...used].map(([i, width]) => [i, nodes[i].y + (nodes[i].height - width) / 2] as [number, number]),
      );
      for (const l of [...own].sort((p, q) => (side === "from" ? p.to - q.to : p.from - q.from))) {
        const top = next.get(l[side])!;
        l[y] = top + l.width / 2;
        next.set(l[side], top + l.width);
      }
    };
    stack("from", "y0");
    stack("to", "y1");
    links.push(...own);
  };
  connect("model", "supplier");
  connect("supplier", "share");
  return { nodes, links, height };
}

/** A band between two columns, in a box one unit wide. */
export function band(y0: number, y1: number, width: number) {
  const w = Math.max(1.5, width) / 2;
  const n = (v: number) => Number(v.toFixed(2));
  return (
    `M0 ${n(y0 - w)}C.5 ${n(y0 - w)} .5 ${n(y1 - w)} 1 ${n(y1 - w)}` +
    `V${n(y1 + w)}C.5 ${n(y1 + w)} .5 ${n(y0 + w)} 0 ${n(y0 + w)}Z`
  );
}

/** Nodes and links on any path through one node. */
export function throughNode(layout: { nodes: FlowNode[]; links: FlowLink[] }, at: number) {
  const nodes = new Set([at]);
  const links = new Set<FlowLink>();
  const walk = (side: "from" | "to", other: "from" | "to") => {
    const queue = [at];
    while (queue.length) {
      const i = queue.pop()!;
      for (const l of layout.links) {
        if (l[side] !== i) continue;
        links.add(l);
        if (!nodes.has(l[other])) queue.push(l[other]);
        nodes.add(l[other]);
      }
    }
  };
  walk("from", "to");
  walk("to", "from");
  return { nodes, links };
}

export type Supplied = { model: string; ready: number; groups: { apis: Api[]; shares: Candidate[] }[] };
/** One entry per model. APIs with the same Shares in the same state share a list. */
export function supplyByModel(supply: SupplyRow[]): Supplied[] {
  const models = new Map<string, Supplied>();
  for (const { model, api, shares } of supply) {
    const entry = models.get(model) ?? { model, ready: 0, groups: [] };
    models.set(model, entry);
    const signature = (list: Candidate[]) => JSON.stringify(list.map((s) => [s.share, s.state, s.reason]));
    const same = entry.groups.find((g) => signature(g.shares) === signature(shares));
    if (same) same.apis.push(api);
    else entry.groups.push({ apis: [api], shares });
  }
  for (const m of models.values())
    m.ready = new Set(m.groups.flatMap((g) => g.shares.filter((s) => s.state === "ready").map((s) => s.share))).size;
  // A model nobody can serve right now comes first.
  return [...models.values()].sort(
    (a, b) => Number(a.ready > 0) - Number(b.ready > 0) || a.model.localeCompare(b.model),
  );
}

export type Move = { atMs: number; from: string; to: string; why: string };
export type Conversation = {
  id: string;
  buyer: string;
  requests: number;
  shares: number;
  accounts: number;
  keys: number;
  models: string[];
  firstMs: number;
  lastMs: number;
  moved: number;
  /** The latest ones, oldest first. */
  moves: Move[];
};
export type Partner = { id: string; attempts: number; lastMs: number };
export type BuyerRow = {
  id: string;
  requests: number;
  attempts: number;
  sessions: number;
  keys: number;
  /** Most accounts of one supplier in one day. */
  peakDay: number;
  paidUnits: string | null;
  accounts: number;
  lastMs: number;
  partners: Partner[];
};
export type AccountRow = {
  id: string;
  supplier: string | null;
  shares: string[];
  attempts: number;
  users: number;
  lastMs: number | null;
  events: number;
  partners: Partner[];
};
/** Someone who was on more lost accounts than chance explains, or on one at all. */
export type Suspect = {
  id: string;
  level: "low" | "medium" | "high";
  used: number;
  lost: number;
  allUsed: number;
  allLost: number;
  chance: number;
  attempts: number;
  accounts: string[];
};
export type AccountEvent = {
  /** Who used the account in the week before, the most suspect first. */
  buyers: number;
  attempts: number;
  partners: Pick<Partner, "id" | "attempts">[];
  id: number;
  pool: string;
  share: string;
  supplier: string | null;
  kind: string;
  source: string;
  firstMs: number;
  lastMs: number;
  signals: number;
  orderId: string | null;
  http: number | null;
  code: string | null;
  note: string | null;
  dismissedMs: number | null;
  recoveredMs: number | null;
};
export type AffinityData = {
  /** Accounts per buyer and supplier. A group of 0 means no limit. */
  limits: { group: number; daily: number };
  suspects: Suspect[];
  stats: {
    requests: number;
    tagged: number;
    sessions: number;
    continued: number;
    settled: number;
    moves: Record<string, number>;
    buyers: number;
    accounts: number;
  };
  conversations: Conversation[];
  buyers: BuyerRow[];
  accounts: AccountRow[];
  events: AccountEvent[];
  names: Names;
  nowMs: number;
};
/** The last Share could still have taken the request. */
const AVOIDABLE = new Set(["cheaper", "model", "key", "unpinned"]);
/** Why conversations moved, the avoidable reasons first. */
export function moveReasons(moves: Record<string, number>) {
  const list = Object.entries(moves)
    .map(([why, n]) => ({ why, n, avoidable: AVOIDABLE.has(why) }))
    .sort((a, b) => Number(b.avoidable) - Number(a.avoidable) || b.n - a.n || a.why.localeCompare(b.why));
  const total = list.reduce((n, x) => n + x.n, 0);
  return { list, total, avoidable: list.reduce((n, x) => n + (x.avoidable ? x.n : 0), 0) };
}
