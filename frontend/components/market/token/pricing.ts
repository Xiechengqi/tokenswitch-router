import type { KeyScope, Model, Price, Rates, Words } from "./common";

type Offers = { models: Pick<Model, "model" | "supplier" | "coefficientPpm" | "price">[] };

/** "0.1" as 100000, or undefined when it is not a usable discount. */
export function parseMultiple(text: string) {
  const [whole, fraction = ""] = text.split(".");
  const ppm = /^\d{1,3}(?:\.\d{1,6})?$/.test(text) ? Number(whole + fraction.padEnd(6, "0")) : 0;
  return ppm >= 1 && ppm <= 100000000 ? ppm : undefined;
}

/** 100000 reads as "0.1". */
export const multiple = (ppm: number) => String(Number((ppm / 1000000).toFixed(6)));

export function priceBadge(ppm: number, w: Words) {
  if (ppm === 1_000_000) return w("原价", "List price");
  if (ppm > 1_000_000) return "× " + multiple(ppm);
  return w(ppm / 100_000 + " 折", (1_000_000 - ppm) / 10_000 + "% off");
}

function usd(amount: bigint, decimals: number) {
  const digits = amount.toString().padStart(decimals + 1, "0");
  const fraction = digits.slice(-decimals).replace(/0+$/, "");
  return "$" + digits.slice(0, -decimals) + "." + fraction.padEnd(2, "0");
}

export function rate(s: string | null | undefined, ppm: number, netBps = 10000) {
  if (s == null) return "—";
  return usd(BigInt(s) * BigInt(ppm) * BigInt(netBps), 16);
}

const fields = ["freshInput", "cacheRead", "cacheWrite5m", "cacheWrite1h", "cacheWriteUnknown", "output"] as const;
type Field = typeof fields[number];
type Usage = Record<Field, number>;
export type EstimateMix = { asOfMs: number; base: Usage; long: Usage };

const TOKENS = 100_000_000;
const empty: Usage = { freshInput: 0, cacheRead: 0, cacheWrite5m: 0, cacheWrite1h: 0, cacheWriteUnknown: 0, output: 0 };
const defaults = {
  base: { ...empty, freshInput: 1_700_000, cacheRead: 98_000_000, output: 300_000 },
  long: empty,
};

function tariff(rates: Rates, field: Field) {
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

function quote(price: Price, ppm: number, usage: typeof defaults) {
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
    items,
    hitRate: percent(reads, TOKENS - output),
    outputShare: percent(output),
    longShare: percent(longTokens),
  };
}

/** Use one model-wide distribution with each supplier's current tariff and multiplier. */
export function estimate100M(price: Price, ppm: number, mix?: EstimateMix | null) {
  if (mix && Number.isSafeInteger(mix.asOfMs) && mix.asOfMs > 0) {
    const recent = quote(price, ppm, mix);
    if (recent) return { ...recent, asOfMs: mix.asOfMs };
  }
  // Never treat usage with a missing tariff as free. Show the default only if fully priced.
  const fallback = quote(price, ppm, defaults);
  return fallback && { ...fallback, asOfMs: null };
}

export function allowsOffer(m: Offers["models"][number], scope: KeyScope | null, cap?: number | null) {
  const list = scope?.[m.supplier];
  return !!m.price && (cap == null || m.coefficientPpm <= cap) && (!scope || list === null || !!list?.includes(m.model));
}

export const callable = (catalog: Offers, scope: KeyScope | null, cap?: number | null, model?: string) =>
  catalog.models.find((m) => (!model || m.model === model) && allowsOffer(m, scope, cap))?.model;

type ScopeStatus = "listed" | "retired" | "capped";
export type ScopeTag = {
  model: string | null;
  /** Keep the saved scope visible when a supplier raises its price. */
  suppliers: Map<string, ScopeStatus>;
};

export function scopeTags(scope: KeyScope, catalog: Offers, cap: number | null) {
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
  for (const { model, supplier, coefficientPpm } of catalog.models) {
    const status = cap != null && coefficientPpm > cap ? "capped" : "listed";
    const all = tags.get("supplier/" + supplier);
    if (all && all.suppliers.get(supplier) !== "listed") all.suppliers.set(supplier, status);
    const tag = tags.get("model/" + model);
    if (all || tag?.suppliers.has(supplier)) tag?.suppliers.set(supplier, status);
  }
  return [...tags];
}
