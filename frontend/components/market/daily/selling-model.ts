import { isSeatIdle } from "@/components/dashboard/share-market/seat-availability";
import { isTerminalSubscription } from "@/components/dashboard/share-market/subscription-utils";
import type { ShareMarketListing } from "@/lib/types";
import { sellingAttention } from "./messages";
import { newBuyerQuota, percent, planName, type Offer, type Policy, type Words } from "./model";

export function oldSeatRows(listings: Pick<ShareMarketListing, "id" | "shareId" | "shareName" | "subdomain" | "status" | "seats">[]) {
  return listings.flatMap((listing) => {
    const { id, shareId, status, seats } = listing;
    let free = 0, rented = 0;
    for (const seat of seats) {
      if (seat.readOnly || seat.status === "retired") continue;
      // The daily market also waits for grants and revocations to finish.
      const occupied = seat.subscription
        ? !isTerminalSubscription(seat.subscription.status)
        : ["reserved", "occupied", "revoking"].includes(seat.status);
      if (occupied) rented++;
      else if (status === "active" && isSeatIdle(seat)) free++;
    }
    if (status !== "active" && (status !== "closed" || !rented)) return [];
    const shareName = listing.subdomain?.trim() || listing.shareName;
    return [{ id, shareId, shareName, free, rented, canSwitch: status === "active" && !rented }];
  });
}

export function relistHint(offers: Offer[], shareId: string, w: Words) {
  // me/offers returns closed listings newest first, including those with no buyers.
  const last = offers.find(offer => offer.status === "closed" && offer.shareId === shareId);
  if (last?.uptimeMilli == null || last.watchedMs == null) return;
  const up = percent(last.uptimeMilli);
  const hint = w(`这个 Share 近 7 天可用 ${up}，重新上架后照样显示。`,
    `This Share was up ${up} over the last 7 days. That stays after you relist it.`);
  return last.steady === false ? hint + w("低于 95%，会标「常中断」。", " Below 95% it is marked as often down.") : hint;
}

export function sellingRows(offers: Offer[], now: number, w: Words, policy?: Policy) {
  const group = { active: 0, paused: 1, closed: 2 };
  const priority = (attention: ReturnType<typeof sellingAttention>) => attention?.rank ?? Number.MAX_SAFE_INTEGER;
  return offers.map(offer => ({ offer, attention: sellingAttention(offer, now, w, policy) }))
    .sort((a, b) => group[a.offer.status] - group[b.offer.status]
      || (a.offer.status === "closed" ? 0 : priority(a.attention) - priority(b.attention)));
}

export type SellingSummary = {
  monthNetUnits: string;
  pendingUnits: string;
  buyers: number;
  refunded30dUnits: string;
};

export function sellingOverview(offers: Offer[], summary?: SellingSummary, policy?: Policy) {
  if (!summary || !offers.length) return;
  let sold = 0, available = 0, whole = 0;
  // soldParts belongs to the Share. Its new and closed listings can coexist.
  const seen = new Set<string>();
  for (const offer of offers) {
    if (seen.has(offer.shareId)) continue;
    seen.add(offer.shareId);
    if (offer.whole) {
      whole++;
      continue;
    }
    sold += offer.soldDailyUsd;
    if (offer.status === "active" && !offer.outage && !newBuyerQuota(offer, policy).blockedReason) {
      available += offer.availableDailyUsd;
    }
  }
  return { ...summary, sold, available, whole };
}

export function listingSales(offer: Offer, w: Words, day: (ms: number) => string) {
  if (offer.whole) {
    if (offer.rentedUntilMs) {
      const end = day(offer.rentedUntilMs);
      return w(`已租到 ${end}`, `Rented until ${end}`);
    }
    return offer.buyers ? w("已预订", "Booked") : w("待租", "For rent");
  }
  const buyers = w(`${offer.buyers} 位买家`, `${offer.buyers} ${offer.buyers === 1 ? "buyer" : "buyers"}`);
  return `$${offer.soldDailyUsd} / $${offer.totalDailyUsd} · ${buyers}`;
}

export function sellingTarget(offers: Offer[], focus?: string, buyer?: string) {
  const matching = offers.filter(offer => !focus || offer.shareId === focus);
  if (buyer) return matching.find(offer => offer.subscriptionIds?.includes(buyer))
    ?? matching.find(offer => offer.departedIds?.includes(buyer))
    ?? (focus ? matching[0] : undefined);
  if (focus) return matching.find(offer => offer.ending) ?? matching[0];
}

export function linkedDeparture(offers: Offer[], focus?: string, buyer?: string) {
  if (!buyer) return;
  const target = sellingTarget(offers, focus, buyer);
  return target?.departedIds?.includes(buyer) ? target : undefined;
}

export function listingExpanded(choices: Record<string, boolean>, id: string, count: number, target?: string) {
  return choices[id] ?? (count === 1 || id === target);
}

export function filterSelling(rows: ReturnType<typeof sellingRows>, query: string, onlyAttention: boolean, w: Words) {
  const searchable = rows.length >= 5;
  const needle = searchable && query.trim().toLowerCase();
  const attentionCount = rows.filter(row => row.attention).length;
  const matching = rows.filter(({ offer, attention }) =>
    (!onlyAttention || !attentionCount || attention) &&
    (!needle || offer.shareName?.toLowerCase().includes(needle) || planName(offer, w).toLowerCase().includes(needle)));
  return { matching, searchable, attentionCount };
}

export function hasRefunds(offers: Offer[], summary?: SellingSummary) {
  return BigInt(summary?.refunded30dUnits ?? 0) > 0n || offers.some(offer => BigInt(offer.refundedUnits) > 0n);
}
