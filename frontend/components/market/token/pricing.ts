import { decimalText, relativePrice } from "@/lib/market-price";
import type { KeyScope, Model, Price, Rates, Words } from "./common";

type Offer = Pick<Model, "model" | "supplier" | "coefficientPpm" | "price"> &
  Partial<Pick<Model, "quote" | "available" | "busy">>;

export type OfficialChange = { from: Record<string, string>; to: Record<string, string>; atMs: number };

export const shortDay = (w: Words, ms: number) =>
  new Date(ms).toLocaleDateString(w("zh-CN", "en-US"), { month: "short", day: "numeric", timeZone: "UTC" });

export function officialPriceText(w: Words, change?: OfficialChange | null, now = Date.now()) {
  if (!change || change.atMs > now || now - change.atMs >= 7 * 86_400_000) return;
  const labels: Record<string, string> = {
    read: w("缓存读取", "cache read"),
    "5m": w("缓存写入 5 分钟", "5m cache write"),
    "1h": w("缓存写入 1 小时", "1h cache write"),
  };
  const prices = (values: Record<string, string>) => Object.entries(values).map(([key, value]) => {
    const [tier, field] = key.split("/");
    return [tier === "long" && w("长上下文", "long context"), labels[field], value].filter(Boolean).join(" ");
  }).join(w("、", ", "));
  const day = shortDay(w, change.atMs);
  const from = prices(change.from);
  const to = prices(change.to);
  return w(`官方价 ${day} 从 ${from} 变成 ${to}`, `List price changed from ${from} to ${to} on ${day}`);
}

export function priceError(w: Words, error: Error & { code?: string; details?: Record<string, unknown> }) {
  const model = error.details?.model;
  return error.code === "market_price_unavailable" && typeof model === "string"
    ? w(`${model} 缺少官方价。请先补价或关闭这个模型。`, `${model} has no list price. Add a price or disable the model.`)
    : error.message;
}

type Unit = "折" | "%";
/** null means empty (inherit or uncapped), undefined means invalid. */
export type DiscountDraft = { ppm: number | null | undefined; text?: string; unit?: Unit };

export function editDiscount(raw: string, unit: Unit, daily = false): DiscountDraft {
  const text = raw.replace(/\s/g, "").replaceAll("。", ".");
  if (!text) return { ppm: null };
  const places = unit === "折" ? 5 : 4;
  const [whole, fraction = ""] = text.split(".");
  const ppm = /^\d+(?:\.\d*)?$/.test(text) && fraction.length <= (daily ? 2 : places)
    ? Number(whole + fraction.padEnd(places, "0")) : 0;
  const valid = daily ? ppm >= 1 && ppm <= 1_000_000 && ppm % 1000 === 0 : ppm >= 1 && ppm <= 100_000_000;
  return { text, unit, ppm: valid ? ppm : undefined };
}

/** Keep unfinished input such as "1." while editing. Never reparse a draft on a locale change. */
export function discountText(draft: DiscountDraft, unit: Unit) {
  if (draft.unit === unit || draft.ppm == null) return draft.text ?? "";
  return decimalText(draft.ppm, unit === "折" ? 5 : 4);
}

export function priceBadge(ppm: number, w: Words) {
  return relativePrice(ppm, w, "list");
}

export function listPriceText(ppm: number, w: Words) {
  const badge = priceBadge(ppm, w);
  if (ppm === 1_000_000) return badge;
  return (ppm < 1_000_000 ? w("官方价 ", "List price, ") : w("官方价", "")) + badge;
}

/** Keep the fee in basis points until display, even when net proceeds are below one ppm. */
export function sellerPrice(ppm: number, feeBps: number, w: Words, high = ppm): string {
  const low = ppm * (10_000 - feeBps);
  const top = high * (10_000 - feeBps);
  const list = 10_000_000_000;
  if (Math.sign(low - list) !== Math.sign(top - list)) {
    return sellerPrice(ppm, feeBps, w) + w("至", " to ") + sellerPrice(high, feeBps, w);
  }
  const span = (places: number, base = 0) =>
    decimalText(low - base, places) + (low === top ? "" : "–" + decimalText(top - base, places));
  if (low < list) return w(span(9) + " 折", span(8) + "% of list");
  if (low === list) return priceBadge(1_000_000, w);
  const extra = span(8, list) + "%";
  return w("溢价 " + extra, extra + " above list");
}

export function usd(amount: bigint, decimals: number) {
  const digits = amount.toString().padStart(decimals + 1, "0");
  const fraction = digits.slice(-decimals).replace(/0+$/, "");
  return "$" + digits.slice(0, -decimals) + "." + fraction.padEnd(2, "0");
}

export function outputCost(m: Pick<Model, "price" | "coefficientPpm">) {
  return BigInt(m.price?.rates["standard/base"]?.output ?? 1) * BigInt(m.coefficientPpm);
}

/** What the order goes by. `outputCost` is what a buyer pays. */
export const actualCost = (m: Pick<Model, "price" | "coefficientPpm" | "burnMilli">) => outputCost(m) * BigInt(m.burnMilli ?? 1000);

export function rate(s: string | null | undefined, ppm: number, netBps = 10000) {
  if (s == null) return "—";
  return usd(BigInt(s) * BigInt(ppm) * BigInt(netBps), 16);
}

const fields = ["freshInput", "cacheRead", "cacheWrite5m", "cacheWrite1h", "cacheWriteUnknown", "output"] as const;
export type Field = typeof fields[number];
export type Usage = Record<Field, number>;
type Basket = { base: Usage; long: Usage };
export type EstimateMix = Basket & { asOfMs: number };
/** One basket for each usage, or null without enough orders. */
export type EstimateMixes = { coding: EstimateMix | null; calls: EstimateMix | null };

const TOKENS = 100_000_000;
const empty: Usage = { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 };
/** 100M tokens, all at the standard tier. */
export const basketOf = (usage: Partial<Usage>): Basket => ({ base: { ...empty, ...usage }, long: empty });

export function tariff(rates: Rates, field: Field) {
  if (field === "freshInput") return rates.input;
  if (field !== "cacheWriteUnknown") return rates[field];
  // The settlement policy prices an unspecified TTL at the highest available write rate.
  const { cacheWrite5m: short, cacheWrite1h: long } = rates;
  if (short == null || long == null) return short ?? long;
  return BigInt(short) >= BigInt(long) ? short : long;
}

/** Round only for display, with extra digits for small line items. */
function displayCost(cost: bigint, decimals: 2 | 4) {
  const step = 10n ** BigInt(18 - decimals);
  if (cost > 0n && cost < step) return "<" + usd(1n, decimals);
  return usd((cost + step / 2n) / step, decimals);
}

function quote(price: Price, ppm: number, usage: Basket) {
  const items: { tier: "base" | "long"; field: Field; tokens: number; amount: string; exact: string }[] = [];
  let total = 0n;
  let counted = 0;
  let longTokens = 0;
  for (const tier of ["base", "long"] as const) {
    const rates = price.rates["standard/" + tier];
    for (const field of fields) {
      const tokens = usage[tier]?.[field];
      if (!Number.isSafeInteger(tokens) || tokens < 0 || tokens > TOKENS) return null;
      if (!tokens) continue;
      if (!rates) return null;
      const unit = tariff(rates, field);
      if (unit == null) return null;
      // Micros per million tokens × millionths of list price × tokens = 10^-18 USD.
      const cost = BigInt(unit) * BigInt(ppm) * BigInt(tokens);
      total += cost;
      counted += tokens;
      if (tier === "long") longTokens += tokens;
      items.push({ tier, field, tokens, amount: displayCost(cost, 4), exact: usd(cost, 18) });
    }
  }
  if (counted !== TOKENS) return null;
  const output = usage.base.output + usage.long.output;
  const reads = usage.base.cacheRead + usage.long.cacheRead;
  const percent = (part: number, whole = TOKENS) => whole ? Number((100 * part / whole).toFixed(2)) + "%" : "—";
  return {
    total: displayCost(total, 2),
    costUsd: Number(total) / 1e18,
    items,
    hitRate: percent(reads, TOKENS - output),
    outputShare: percent(output),
    longShare: percent(longTokens),
  };
}

/** Use one model-wide distribution with each supplier's current rates. */
export function estimate100M(price: Price, ppm: number, mix: EstimateMix | null | undefined, assumed: Basket | null) {
  if (mix && Number.isSafeInteger(mix.asOfMs) && mix.asOfMs > 0) {
    const recent = quote(price, ppm, mix);
    if (recent) return { ...recent, asOfMs: mix.asOfMs };
  }
  // Never treat usage with a missing tariff as free. Show the default only if fully priced.
  const fallback = assumed && quote(price, ppm, assumed);
  return fallback && { ...fallback, asOfMs: null };
}

export function allowsOffer(m: Offer, scope: KeyScope | null, cap?: number | null) {
  const list = scope?.[m.supplier];
  return !!m.price && (cap == null || m.coefficientPpm <= cap) && (!scope || list === null || !!list?.includes(m.model));
}

/** One choice per model. Suppliers can charge different prices for it. */
export function fallbackPrices(offers: Offer[], scope: KeyScope | null) {
  const prices = new Map<string, Set<string>>();
  for (const offer of offers) {
    const base = offer.price?.rates["standard/base"];
    if (!base || !allowsOffer(offer, scope)) continue;
    const { model, coefficientPpm } = offer;
    const rows = prices.get(model) ?? new Set<string>();
    rows.add(rate(base.input, coefficientPpm) + " / " + rate(base.output, coefficientPpm));
    prices.set(model, rows);
  }
  return prices;
}

type ScopeStatus = "listed" | "retired" | "capped" | "offline";
export type ScopeTag = {
  model: string | null;
  /** Keep the saved scope visible when a supplier raises its price. */
  suppliers: Map<string, ScopeStatus>;
};

export function scopeTags(scope: KeyScope, catalog: { open?: boolean; models: Offer[] }, cap: number | null) {
  const tags = new Map<string, ScopeTag>();
  for (const [supplier, list] of Object.entries(scope)) {
    for (const model of list ?? [null]) {
      const id = model === null ? "supplier/" + supplier : "model/" + model;
      const tag = tags.get(id) ?? { model, suppliers: new Map<string, ScopeStatus>() };
      tag.suppliers.set(supplier, "retired");
      tags.set(id, tag);
    }
  }
  // Keep an "all models" grant as one tag, but count that supplier for
  // explicitly named models it also serves. Never expand the saved rules.
  // Match the catalog's offline status. A busy or unpriced offer isn't offline.
  const offline = (m: Offer) => catalog.open && m.price && m.quote && m.available === 0 && !m.busy;
  const live = new Set(catalog.models.filter((m) => !offline(m)).map((m) => m.supplier));
  for (const offer of catalog.models) {
    const { model, supplier, coefficientPpm } = offer;
    const capped = cap != null && coefficientPpm > cap;
    const all = tags.get("supplier/" + supplier);
    if (all && (!capped || all.suppliers.get(supplier) === "retired"))
      all.suppliers.set(supplier, capped ? "capped" : live.has(supplier) ? "listed" : "offline");
    const tag = tags.get("model/" + model);
    // One supplier can serve this model through several endpoints.
    if (tag && (all || tag.suppliers.has(supplier)) && tag.suppliers.get(supplier) !== "listed")
      tag.suppliers.set(supplier, capped ? "capped" : offline(offer) ? "offline" : "listed");
  }
  return [...tags];
}
