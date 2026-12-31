/** What a price comes to when the seller reports more usage than the Router
 * counts. Only for comparing and explaining: nobody is charged by it. */
import { relativePrice } from "../../lib/market-price";
import type { Words } from "./token/common";

/** How much faster quota or balance is used up, per mille. Empty without a finding. */
export type Burn = number | null | undefined;

/** For comparisons only: a thousand times the price. */
export const actual = (price: number, burn: Burn) => price * (burn ?? 1000);

/** Offers without a finding, or all of them when every one has one. */
export function honest<T extends { burnMilli?: Burn }>(items: T[]): T[] {
  const kept = items.filter((item) => item.burnMilli == null);
  return kept.length ? kept : items;
}

/** "2.4" for 2400. Small factors keep a second decimal, or 1.05 would read 1.1. */
export const burnTimes = (burn: number) =>
  (burn / 1000).toLocaleString("en-US", { maximumFractionDigits: burn < 2000 ? 2 : 1 });

/** The usage a daily quota is good for, or null below one cent. */
export function quotaCovers(dailyUsd: number, burn: number) {
  const amount = (dailyUsd * 1000) / burn;
  return amount < 0.01
    ? null
    : "$" + amount.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
}

/** Two or three figures, more would look exact. */
export const aboutPpm = (ppm: number) => Math.max(1, Math.round(Number(ppm.toPrecision(ppm < 100_000 ? 2 : 3))));

/** The list price and, with a finding, about what it comes to. */
export function priceParts(ppm: number, burn: Burn, w: Words): string[] {
  const list = relativePrice(ppm, w, "list");
  if (burn == null) return [list];
  const about = aboutPpm(actual(ppm, burn) / 1000);
  return [
    w("标价 ", "Listed ") + list,
    about >= 1_000_000
      ? w("实际不比官方价便宜", "no cheaper than the official price")
      : w("实际约 ", "about ") + relativePrice(about, w, "list") + w("", " in practice"),
  ];
}

/** Only the estimate, or nothing without a finding. */
export const actualText = (ppm: number, burn: Burn, w: Words) => (burn == null ? "" : priceParts(ppm, burn, w)[1]);

export const priceText = (ppm: number, burn: Burn, w: Words) => priceParts(ppm, burn, w).join(" · ");
