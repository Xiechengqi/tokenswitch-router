import { voucherMaxBatch, type Listing, type VoucherPricing } from "./market-vouchers";

/** How one listing can cover the missing balance, using only numbers already on the page. */
export type VoucherErrandCoverage = {
  /** Cards needed to cover the whole shortfall, before stock/order limits. */
  neededQuantity: number;
  /** Cards this order can hold at most. */
  maxQuantity: number;
  covers: boolean;
  /** Total payment for `neededQuantity`, in the listing's currency. */
  totalMinor: number | null;
  /** Face value available within stock/order limits, in minor USD units. */
  upToMinor: number;
  /** Total payment as USD micro-cents for sorting; null when CNY has no live rate. */
  compareMicros: bigint | null;
};

const MICROS = 1_000_000n;

export function voucherErrandCoverage(
  listing: Pick<Listing, "faceMinor" | "stock" | "priceMinor" | "currency">,
  shortfallMinor: number,
  pricing: Pick<VoucherPricing, "usdCnyRateMicros">,
  allowanceMinor?: number,
): VoucherErrandCoverage {
  const face = Math.max(1, Math.floor(listing.faceMinor));
  const neededQuantity = Math.max(1, Math.ceil(shortfallMinor / face));
  const orderCap = allowanceMinor == null ? Number.POSITIVE_INFINITY : Math.floor(Math.max(0, allowanceMinor) / face);
  const maxQuantity = Math.max(0, Math.min(Math.floor(listing.stock), voucherMaxBatch, orderCap));
  const totalMinor = listing.priceMinor === null ? null : neededQuantity * listing.priceMinor;
  let compareMicros: bigint | null = null;
  if (totalMinor !== null) {
    if (listing.currency === "USD") compareMicros = BigInt(totalMinor) * MICROS;
    else if (listing.currency === "CNY" && pricing.usdCnyRateMicros !== null && pricing.usdCnyRateMicros > 0) {
      compareMicros = (BigInt(totalMinor) * MICROS * MICROS) / BigInt(pricing.usdCnyRateMicros);
    }
  }
  return {
    neededQuantity,
    maxQuantity,
    covers: maxQuantity >= neededQuantity && totalMinor !== null,
    totalMinor,
    upToMinor: face * maxQuantity,
    compareMicros,
  };
}

/** Covering listings first, cheapest total payment first. Anything that cannot
 * be compared keeps its server order, including exact ties. */
export function sortVoucherErrandListings<T>(
  items: readonly T[],
  coverage: (item: T) => VoucherErrandCoverage | undefined,
): T[] {
  return items
    .map((item, index) => ({ item, index, cover: coverage(item) }))
    .sort((a, b) => {
      const ac = a.cover?.covers === true;
      const bc = b.cover?.covers === true;
      if (ac !== bc) return ac ? -1 : 1;
      if (ac && bc && a.cover?.compareMicros != null && b.cover?.compareMicros != null) {
        if (a.cover.compareMicros !== b.cover.compareMicros) return a.cover.compareMicros < b.cover.compareMicros ? -1 : 1;
      }
      return a.index - b.index;
    })
    .map(({ item }) => item);
}

/** The stock-alert condition for an open balance errand. Whole dollars only;
 * more than the API's $1,000 ceiling cannot be represented truthfully. */
export function voucherErrandAlertCriteria(shortfallMinor: number): Record<string, unknown> | null {
  if (!Number.isFinite(shortfallMinor) || shortfallMinor <= 0) return {};
  const amountUsd = Math.ceil(shortfallMinor / 100);
  return amountUsd <= 1000 ? { amountUsd } : null;
}
