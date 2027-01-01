import type { Model, Price, Words } from "./common";
import { basketOf, estimate100M, type EstimateMix, type Usage } from "./pricing";

/** The way of using a model that an estimate stands for. */
export type Use = "coding" | "calls" | "mine";
/** The buyer's own usage. `orders` is how many orders it is based on, 500 at most. */
export type OwnMix = EstimateMix & { orders: number };
export type UsageView = { use: Use; mine?: OwnMix | null };

const OWN_MAX = 500;
const linkedUses = ["coding", "calls"];

export function usageName(use: Use, w: Words) {
  return { coding: w("写代码", "Coding tools"), calls: w("程序调用", "API calls"), mine: w("我的用法", "My usage") }[use];
}

export const ownSource = (w: Words, orders: number) =>
  orders >= OWN_MAX
    ? w(`你最近 ${orders} 单`, `Your last ${orders} orders`)
    : w(`你近 30 天 ${orders} 单`, `Your ${orders} orders in the last 30 days`);

export function usageHint({ use, mine }: UsageView, w: Words) {
  if (use === "coding")
    return w(
      "Claude Code、Codex 这类工具，反复读同一段上下文，大部分走缓存。",
      "Tools like Claude Code and Codex read the same context again and again, mostly from the cache.",
    );
  if (use === "calls")
    return w("每次请求互不相关，基本不走缓存。", "Each request stands alone, with hardly any cache reads.");
  const source = ownSource(w, mine?.orders ?? 0);
  return w(source + "的实际用量。", "Actual usage from " + source.replace("Your", "your") + ".");
}

/** The link first, then the last choice, then the buyer's own usage. */
export function pickUse(linked: string | null, saved: string | null, hasOwn: boolean): Use {
  if (linked && linkedUses.includes(linked)) return linked as Use;
  if (saved && linkedUses.includes(saved)) return saved as Use;
  return hasOwn ? "mine" : "coding";
}

type Stored = Pick<Storage, "getItem" | "setItem">;
const key = (user?: string) => "tokenswitch_token_market_use:" + (user ?? "");

export function readUse(store: () => Stored, user?: string) {
  try {
    return store().getItem(key(user));
  } catch {
    return null;
  }
}

export function saveUse(store: () => Stored, user: string | undefined, use: Use) {
  try {
    store().setItem(key(user), use);
  } catch {
    // Without storage the choice lasts until the page is loaded again.
  }
}

export const idOf = (m: Pick<Model, "supplier" | "model">) => m.supplier + "/" + m.model;

export function offerFrom(params: URLSearchParams) {
  const model = params.get("model");
  return params.get("offer") ?? (model ? "_/" + model : "");
}

/** A shared link opens with the same usage. Personal usage stays with its owner. */
export function offerHref(offer: string, use: Use) {
  const query = new URLSearchParams({ offer });
  if (use !== "mine") query.set("use", use);
  return "/token-market/?" + query;
}

const coding = basketOf({ freshInput: 1_700_000, cacheRead: 98_000_000, output: 300_000 });
const calls = basketOf({ freshInput: 95_000_000, output: 5_000_000 });

/**
 * What to assume without enough orders. Claude is billed for cache writes, and
 * coding tools write with every turn. Other models may carry a write price too,
 * but their receipts report no writes.
 */
function assumed(model: string, price: Price, use: Use) {
  if (use === "mine") return null;
  if (use === "calls") return calls;
  const rates = price.rates["standard/base"];
  if (!/claude/i.test(model) || (rates?.cacheWrite5m == null && rates?.cacheWrite1h == null)) return coding;
  const write = { [rates.cacheWrite5m == null ? "cacheWriteUnknown" : "cacheWrite5m"]: 6_300_000 };
  return basketOf({ freshInput: 400_000, cacheRead: 92_700_000, output: 600_000, ...write });
}

/** Without a price of its own, a cache write is billed as ordinary input. */
const billsWrites = (price: Price) =>
  price.rates["standard/base"]?.cacheWrite5m != null || price.rates["standard/base"]?.cacheWrite1h != null;
const unwritten = (u: Usage): Usage => ({
  ...u,
  freshInput: u.freshInput + u.cacheWrite5m + u.cacheWrite1h + u.cacheWriteUnknown,
  cacheWrite5m: 0,
  cacheWrite1h: 0,
  cacheWriteUnknown: 0,
});

type Priced = Pick<Model, "model" | "price" | "coefficientPpm" | "estimateMixes">;

/** The cost of 100M tokens for this usage, or null when a rate it needs is missing. */
export function usageEstimate(m: Priced, { use, mine }: UsageView, ppm = m.coefficientPpm) {
  if (!m.price) return null;
  const mix = use !== "mine" ? m.estimateMixes?.[use]
    : mine && !billsWrites(m.price) ? { ...mine, base: unwritten(mine.base) } : mine;
  return estimate100M(m.price, ppm, mix, assumed(m.model, m.price, use));
}

/** The other usages of the same offer, for one line under its estimate. */
export function otherUses(m: Priced, view: UsageView) {
  const uses: Use[] = view.mine ? ["mine", "coding", "calls"] : ["coding", "calls"];
  return uses.filter((use) => use !== view.use).flatMap((use) => {
    const total = usageEstimate(m, { ...view, use })?.total;
    return total ? [{ use, total }] : [];
  });
}
