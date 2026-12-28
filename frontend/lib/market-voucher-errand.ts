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
type Rates = Pick<VoucherPricing, "usdCnyRateMicros">;

function usdMicros(minor: number | null, currency: Listing["currency"], { usdCnyRateMicros: rate }: Rates) {
  if (minor === null) return null;
  if (currency === "USD") return BigInt(minor) * MICROS;
  return rate && rate > 0 ? BigInt(minor) * MICROS * MICROS / BigInt(rate) : null;
}

export function voucherErrandCoverage(
  listing: Pick<Listing, "faceMinor" | "stock" | "priceMinor" | "currency">,
  shortfallMinor: number,
  pricing: Rates,
  allowanceMinor?: number,
): VoucherErrandCoverage {
  const face = Math.max(1, Math.floor(listing.faceMinor));
  const neededQuantity = Math.max(1, Math.ceil(shortfallMinor / face));
  const orderCap = allowanceMinor == null ? Number.POSITIVE_INFINITY : Math.floor(Math.max(0, allowanceMinor) / face);
  const maxQuantity = Math.max(0, Math.min(Math.floor(listing.stock), voucherMaxBatch, orderCap));
  const totalMinor = listing.priceMinor === null ? null : neededQuantity * listing.priceMinor;
  return {
    neededQuantity,
    maxQuantity,
    covers: maxQuantity >= neededQuantity && totalMinor !== null,
    totalMinor,
    upToMinor: face * maxQuantity,
    compareMicros: usdMicros(totalMinor, listing.currency, pricing),
  };
}

/** At one price: a good record, too few orders to tell, often late, no sales. */
function recordRank(record: Listing["sellerRecord"]) {
  if (!record || record.newSeller) return 3;
  if (record.onTimePercent === null) return 1;
  return record.onTimePercent < 90 ? 2 : 0;
}

/** Covering offers keep their total-cost order across faces. Within a face
 * they need the same quantity, so this also orders them by unit price. */
export function sortVoucherListings<T extends Pick<Listing, "id" | "faceMinor" | "priceMinor" | "currency" | "purchasable" | "sellerRecord">>(
  items: readonly T[],
  pricing: Rates,
  coverage?: ReadonlyMap<string, VoucherErrandCoverage>,
): T[] {
  return items
    .map((item) => {
      const cover = coverage?.get(item.id);
      const price = cover?.covers ? cover.compareMicros : usdMicros(item.priceMinor, item.currency, pricing);
      return { item, covers: !!cover?.covers, price };
    })
    .sort((a, b) => {
      if (a.covers !== b.covers) return a.covers ? -1 : 1;
      const face = a.item.faceMinor - b.item.faceMinor;
      if (!a.covers && face) return face;
      const off = Number(a.item.purchasable === false) - Number(b.item.purchasable === false);
      if (off) return off;
      if (a.price === null || b.price === null) return Number(a.price === null) - Number(b.price === null);
      if (a.price !== b.price) return a.price < b.price ? -1 : 1;
      const x = a.item.sellerRecord, y = b.item.sellerRecord;
      return face || recordRank(x) - recordRank(y)
        || (y?.onTimePercent ?? -1) - (x?.onTimePercent ?? -1)
        || (x?.releaseMinutes ?? Infinity) - (y?.releaseMinutes ?? Infinity)
        || 0;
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
