import { firstUse } from "@/components/market/daily/connection";
import { needsAttention, subscriptionQuota } from "@/components/market/daily/gateway";
import { listedOffers, paidBuyers, type Offer, type Subscription, type Words } from "@/components/market/daily/model";
import { sellingRows } from "@/components/market/daily/selling-model";
import { runningSubscription } from "@/components/market/daily/subscription-state";
import { shareDisplayName } from "@/lib/share-display-name";
import type { ShareView } from "@/lib/types";
import { shareOperationalSummary } from "./operational-status";

export { guideCollapsed } from "./home-mine-preview";

export function ownedShares(shares: ShareView[] | undefined, email?: string) {
  const owner = email?.trim().toLowerCase();
  return owner ? (shares ?? []).filter(s => s.ownerEmail?.trim().toLowerCase() === owner) : [];
}

export function homeSubscriptions(items: Subscription[], now: number, w: Words, triggerId?: string) {
  const ranked = items.filter(runningSubscription).map(s => {
    const urgent = s.status === "renewing" || needsAttention(s, now);
    const rank = urgent ? 0 : firstUse(s) ? 1 : subscriptionQuota(s, now) === "low" ? 2 : 3;
    return { s, rank };
  }).sort((a, b) => a.rank - b.rank);
  // The first successful call can otherwise remove the dialog's return target.
  const index = triggerId ? ranked.findIndex(row => row.s.id === triggerId) : -1;
  if (index >= 3) ranked.splice(2, 0, ...ranked.splice(index, 1));
  const rest = ranked.slice(3);
  const n = rest.length;
  const m = rest.filter(row => row.rank === 0).length;
  return {
    count: ranked.length,
    cards: ranked.slice(0, 3).map(row => row.s),
    more: n ? w(`另有 ${n} 份`, `${n} more ${n === 1 ? "subscription" : "subscriptions"}`)
      + (m ? w(`，其中 ${m} 份需要处理`, ` · ${m} ${m === 1 ? "needs" : "need"} attention`) : "") : "",
  };
}

export type HomeOffers = { items: Offer[]; summary?: { buyers: number } };

export function homeSelling(data: HomeOffers | undefined, now: number, w: Words) {
  const offers = listedOffers(data?.items ?? []);
  const n = offers.length;
  if (!n) return;
  const buyers = data?.summary?.buyers ?? offers.reduce((total, o) =>
    total + (o.subscriptionIds?.length ?? (o.subscriptions ? paidBuyers(o.subscriptions).length : o.buyers)), 0);
  const issues = sellingRows(offers, now, w).flatMap(({ offer, attention }) => {
    if (!attention) return [];
    const name = offer.shareName || offer.shareId;
    return [{ id: offer.id, shareId: offer.shareId, text: name + w("：", ": ") + attention.text }];
  });
  return {
    text: w(`挂售中 ${n} 个 · ${buyers} 个买家`, `${n} ${n === 1 ? "listing" : "listings"} · ${buyers} ${buyers === 1 ? "buyer" : "buyers"}`),
    issues: issues.slice(0, 2),
    more: issues.length > 2 ? w(`等 ${issues.length} 个`, `+${issues.length - 2} more`) : "",
  };
}

type HomeData = { subscriptions?: Subscription[]; offers?: HomeOffers; rentals?: number; owned: ShareView[]; triggerId?: string };

export function homeMineState({ subscriptions, offers, rentals = 0, owned, triggerId }: HomeData, now: number, w: Words) {
  const buyer = homeSubscriptions(subscriptions ?? [], now, w, triggerId);
  const seller = homeSelling(offers, now, w);
  const issues = owned.flatMap(s => {
    const state = shareOperationalSummary(s).state;
    if (state !== "offline" && state !== "degraded") return [];
    // Its listing already says what is wrong.
    if (state === "degraded" && seller?.issues.some(issue => issue.shareId === s.shareId)) return [];
    const status = state === "offline" ? w("离线", "Offline") : w("降级", "Degraded");
    return [{ id: s.shareId, name: shareDisplayName(s, s.shareId), status }];
  });
  return {
    visible: !!(buyer.count || seller || rentals || issues.length),
    buyer, seller,
    shares: issues.slice(0, 3),
    moreShares: issues.length > 3 ? w(`另有 ${issues.length - 3} 个`, `+${issues.length - 3} more`) : "",
    client: rentals ? w(`租用中的 Client ${rentals} 台`, `Renting ${rentals} ${rentals === 1 ? "Client" : "Clients"}`) : "",
  };
}
