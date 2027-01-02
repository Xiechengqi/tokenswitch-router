/*
 * Pure helpers for the home board's Share view, provider tabs and the
 * "rentable Shares first" order. Kept apart from the board so they stay
 * easy to read and to test.
 */
import { shareOperationalSummary } from "@/components/dashboard/operational-status";
import type { GuideShareOffer, MarketGuideResponse } from "@/components/market/guide/compare";
import { clientRentalMode } from "@/lib/client-rental-mode";
import { clientOwnedByViewer, type ClientListTab } from "@/lib/model-routing";
import { canConnectShare } from "@/lib/share-onboarding";
import type { DashboardClient, PublicProviderIdentity, ShareView } from "@/lib/types";

export type BoardView = "client" | "share";

export const BOARD_VIEWS: readonly BoardView[] = ["share", "client"];

export const ALL_PROVIDERS = "all";

export function boardViewFrom(value: unknown): BoardView {
  return value === "client" ? "client" : "share";
}

/** The provider family a Share sells, the key of its provider tab. */
export function shareProviderKey(share: ShareView) {
  const identity = share.providerIdentity;
  return identity?.familyId || identity?.displayName?.trim().toLowerCase() || "unknown";
}

export type BoardProviderTab = {
  key: string;
  identity?: PublicProviderIdentity;
  label: string;
  count: number;
};

/**
 * One tab per provider among `universe`, counted over `scope` (the Shares the
 * other filters leave). A provider with nothing in scope keeps its tab, at 0,
 * so the row does not jump while filtering.
 */
export function boardProviderTabs(universe: ShareView[], scope: ShareView[]): BoardProviderTab[] {
  const tabs = new Map<string, BoardProviderTab>();
  for (const share of universe) {
    const key = shareProviderKey(share);
    if (tabs.has(key)) continue;
    const identity = share.providerIdentity;
    tabs.set(key, { key, identity, label: identity?.displayName || key, count: 0 });
  }
  for (const share of scope) {
    const tab = tabs.get(shareProviderKey(share));
    if (tab) tab.count += 1;
  }
  return [...tabs.values()].sort(
    (left, right) => right.count - left.count || left.label.localeCompare(right.label, undefined, { sensitivity: "base" }),
  );
}

export function matchesProvider(share: ShareView, provider: string) {
  return provider === ALL_PROVIDERS || shareProviderKey(share) === provider;
}

/** Multi-select provider filter: an empty selection keeps every provider. */
export function matchesProviders(share: ShareView, providers: readonly string[]) {
  return !providers.length || providers.includes(shareProviderKey(share));
}

/** Older boards stored one provider key, or "all"; newer ones store a list. */
export function providerSelectionFrom(value: unknown): string[] {
  if (Array.isArray(value)) return [...new Set(value.filter((key): key is string => typeof key === "string" && key !== ALL_PROVIDERS))];
  return typeof value === "string" && value && value !== ALL_PROVIDERS ? [value] : [];
}

export function showShareBuyingHint(shares: ShareView[], authed: boolean) {
  return !authed || !shares.some(share => share.canManage || canConnectShare(share));
}

/** A search that found nothing says nothing about which Shares can be bought. */
export const searchFoundNothing = (query: string, found: number) => Boolean(query.trim()) && !found;

export function canShowShareOffer(share: ShareView) {
  return !share.canManage && !share.userBlocked && !canConnectShare(share);
}

/** Use the same viewer-specific offers for the card, drawer and sort. */
export function boardShareOffers(
  shares: ReadonlyMap<string, ShareView>, guide: MarketGuideResponse["share"] | undefined,
  seats: ReadonlySet<string>, personal: boolean,
) {
  const offers = new Map<string, GuideShareOffer>();
  for (const item of guide?.items ?? []) {
    const share = shares.get(item.shareId);
    if (share && canShowShareOffer(share)) {
      offers.set(share.shareId, item);
    }
  }
  const rentableIds = personal ? new Set<string>() : new Set([...seats, ...offers.keys()]);
  return { offers, rentableIds };
}

/** Rentable Shares first, preserving the order within each group. */
export function rentableFirst(shares: ShareView[], rentableIds: ReadonlySet<string>) {
  if (!rentableIds.size) return shares;
  const rentable = shares.filter((share) => rentableIds.has(share.shareId));
  if (!rentable.length || rentable.length === shares.length) return shares;
  return [...rentable, ...shares.filter((share) => !rentableIds.has(share.shareId))];
}

/** A Share's state as one of the board's status tabs ("available" counts as online). */
export function shareBoardState(share: ShareView) {
  const state = shareOperationalSummary(share).state;
  return state === "available" ? "online" : state;
}

export function shareInStatusTab(share: ShareView, tab: ClientListTab) {
  return tab === "all" || tab === "mine" || shareBoardState(share) === tab;
}

// Group the personal list, never the host's full inventory. Keep filtered
// order and retain Shares whose Client isn't in this dashboard snapshot.
export function groupSharesByClient(shares: ShareView[], hosts: ReadonlyMap<string, DashboardClient>) {
  const byClient = new Map<string, ShareView[]>();
  const unlinked: ShareView[] = [];
  for (const share of shares) {
    const id = hosts.get(share.shareId)?.installation.id;
    if (!id) {
      unlinked.push(share);
      continue;
    }
    const group = byClient.get(id);
    if (group) group.push(share);
    else byClient.set(id, [share]);
  }
  return { byClient, unlinked };
}

// Rented workspaces have their own cards and can be absent from the board.
// A Share grant alone must never bring its host into the personal Client list.
export function personalClients<T extends { installationId: string; releasedAt?: number | null }>(
  clients: DashboardClient[], viewer: string, rentals: readonly T[],
) {
  const leased = new Map<string, T>();
  const boardIds = new Set<string>();
  if (viewer.trim()) {
    for (const row of rentals) {
      if (row.releasedAt == null && !leased.has(row.installationId)) leased.set(row.installationId, row);
    }
    for (const client of clients) {
      // The dashboard can arrive before the workspace list, or outlive a failed refresh.
      if (!leased.has(client.installation.id) &&
          (clientOwnedByViewer(client, viewer) || clientRentalMode(client, viewer) === "mine")) {
        boardIds.add(client.installation.id);
      }
    }
  }
  return { boardIds, workspaces: [...leased.values()], count: boardIds.size + leased.size };
}
