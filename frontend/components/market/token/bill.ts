import type { Order, Price, Rates, Words } from "./common";
import { searchRate } from "./search";
import { rate, tariff, type Field } from "./pricing";

/** Millionths of a dollar, the finest amount the site prints. */
type Micros = bigint;
export type BillLine = { field: Field | "webSearch"; tokens: number; rate: string; amount: Micros };
export type Bill = {
  lines: BillLine[];
  /** The order was charged at the long-context rates. */
  long: boolean;
  /** What a rule added to or took off the metered amount, such as the cap on a stopped order. */
  adjustment: Micros;
};

const FIELDS: Field[] = ["freshInput", "cacheRead", "cacheWrite5m", "cacheWrite1h", "cacheWriteUnknown", "output"];
const UNITS = 8_640_000n;
export const microsOf = (units: string | bigint): Micros => (BigInt(units) * 1_000_000n) / UNITS;

export function reportedOutputRow(w: Words, o: Pick<Order, "status" | "evidence" | "usage">): [string, string][] {
  // A stopped order bills what was sent before the stop, not a limit.
  const reported = o.status === "success" ? o.evidence?.usage?.output : null;
  const billed = o.usage?.output;
  if (reported == null || billed == null || reported <= billed) return [];
  const locale = w("zh-CN", "en-US");
  const count = reported.toLocaleString(locale);
  const limit = billed.toLocaleString(locale);
  return [[
    w("上报输出", "Reported output"),
    w(`${count}，超过本单上限，按 ${limit} 计费`, `${count}, over the order limit. Billed as ${limit}`),
  ]];
}

function ratesOf(price: Price, tier: string, input: number): [Rates | undefined, boolean] {
  const limit = price.longContextThreshold;
  const long = limit != null && (price.longContextInclusive ? input >= limit : input > limit);
  return [price.rates[tier + (long ? "/long" : "/base")], long];
}

/**
 * How the amount due came about: tokens times the price when ordered. The lines
 * and the adjustment always add up to the amount due. Null when nothing was metered.
 */
export function billOf(o: Pick<Order, "usage" | "price" | "dueUnits" | "trialValueUnits" | "searchCount">): Bill | null {
  const used = FIELDS.map((field) => ({ field, tokens: o.usage?.[field] ?? 0 })).filter((x) => x.tokens > 0);
  const searches = o.searchCount ?? 0;
  if (!used.length && !searches) return null;
  const input = used.reduce((n, x) => (x.field === "output" ? n : n + x.tokens), 0);
  const [rates, long] = ratesOf(o.price.price, o.price.tier ?? "standard", input);
  const ppm = o.price.coefficientPpm;
  const lines: BillLine[] = [];
  for (const { field, tokens } of used) {
    const unit = rates && tariff(rates, field);
    if (unit == null) return null;
    // Micros per million tokens × millionths of list price × tokens = 10^-18 USD.
    lines.push({
      field,
      tokens,
      rate: rate(unit, ppm),
      amount: (BigInt(unit) * BigInt(ppm) * BigInt(tokens)) / 1_000_000_000_000n,
    });
  }
  if (searches) {
    const unit = o.price.price.resources?.["tool.web_search"];
    if (!unit) return null;
    lines.push({
      field: "webSearch",
      tokens: searches,
      rate: searchRate(unit, ppm),
      amount: (BigInt(unit) * BigInt(ppm) * BigInt(searches)) / 1_000_000_000_000n,
    });
  }
  const rest = microsOf(o.trialValueUnits ?? o.dueUnits) - lines.reduce((n, x) => n + x.amount, 0n);
  // Dropped fractions belong to the largest line. Anything more is a rule.
  if (rest >= -2n && rest <= BigInt(lines.length) + 1n) {
    const largest = lines.reduce((a, b) => (b.amount > a.amount ? b : a));
    largest.amount += rest;
    return { lines, long, adjustment: 0n };
  }
  return { lines, long, adjustment: rest };
}

/** "$0.0046", with as many digits as it needs. */
export function microsText(value: Micros) {
  const absolute = value < 0n ? -value : value;
  const fraction = (absolute % 1_000_000n).toString().padStart(6, "0").replace(/0+$/, "").padEnd(2, "0");
  return (value < 0n ? "−$" : "$") + (absolute / 1_000_000n).toLocaleString("en-US") + "." + fraction;
}
