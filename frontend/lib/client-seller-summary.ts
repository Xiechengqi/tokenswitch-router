import { onlineRequest, type OnlineSellerItem, type SellerRentalRecord } from "./online-client-market";

type ClientLink = { id: string; name: string; url: string };

/** Whether the signed-in user sells on the Client market. The server decides
 * `canSell`: owning an active Client, or still having listings, rentals or
 * past rentals to look back on. */
export type ClientSellerSummary = {
  ownedClients: number;
  onlineClients: number;
  clients: ClientLink[];
  rentedClients?: ClientLink[];
  pendingClients: { name: string; url: string; createdAt: number }[];
  shareCount: number;
  hasTokenListings: boolean;
  listed: number;
  rented: number;
  history: number;
  canSell: boolean;
};

const count = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0;
const validLink = (c: ClientLink) => c && [c.id, c.name, c.url].every((s) => typeof s === "string" && s.trim());

export function parseClientSellerSummary(value: unknown): ClientSellerSummary {
  const v = value as ClientSellerSummary | null;
  if (!v || ![v.ownedClients, v.onlineClients, v.shareCount, v.listed, v.rented, v.history].every(count)
    || v.onlineClients > v.ownedClients || !Array.isArray(v.clients) || v.clients.length > v.onlineClients
    || !v.clients.every(validLink)
    || (v.rentedClients !== undefined && (!Array.isArray(v.rentedClients) || v.rentedClients.length > 3
      || !v.rentedClients.every((c) => validLink(c) && /^https?:\/\//i.test(c.url))))
    || !Array.isArray(v.pendingClients) || v.pendingClients.length > 3
    || !v.pendingClients.every((c) => c && typeof c.name === "string" && c.name.trim()
      && typeof c.url === "string" && /^https?:\/\//i.test(c.url) && count(c.createdAt) && Number.isFinite(new Date(c.createdAt).getTime()))
    || typeof v.hasTokenListings !== "boolean" || typeof v.canSell !== "boolean") {
    throw new Error("Invalid Client seller summary");
  }
  return v;
}

export async function getClientSellerSummary(signal?: AbortSignal) {
  return parseClientSellerSummary(await onlineRequest<unknown>("seller-summary", "GET", undefined, signal));
}

export type ClientSellerHistoryPage = {
  items: OnlineSellerItem[];
  total: number;
  page: number;
  pageSize: number;
  rentalRecord?: SellerRentalRecord | null;
};

export function matchesClientSellerItem(item: OnlineSellerItem, query: string) {
  const search = query.trim().toLowerCase();
  return !search || [item.label, item.title, item.tenantEmail].some((part) => part?.toLowerCase().includes(search));
}

type CurrentScope = { installationId?: string; signal?: AbortSignal };

export async function getCurrentClientSellerInventory({ installationId, signal }: CurrentScope) {
  const query = new URLSearchParams({ view: "current" });
  if (installationId) query.set("installationId", installationId);
  const { items, rentalRecord } = await onlineRequest<{ items: OnlineSellerItem[]; rentalRecord?: SellerRentalRecord | null }>(
    `seller-inventory?${query}`, "GET", undefined, signal,
  );
  return {
    items: items.filter((item) => item.state !== "released" && (!installationId || item.listingId === installationId)),
    rentalRecord: rentalRecord ?? undefined,
  };
}

export async function getCurrentClientSellerItems(scope: CurrentScope) {
  return (await getCurrentClientSellerInventory(scope)).items;
}

export async function getClientSellerHistory(page: number, search: string, signal?: AbortSignal): Promise<ClientSellerHistoryPage> {
  const query = new URLSearchParams({ view: "history", page: String(page) });
  if (search.trim()) query.set("search", search.trim());
  const result = await onlineRequest<{ items: OnlineSellerItem[] } & Partial<ClientSellerHistoryPage>>(
    `seller-inventory?${query}`, "GET", undefined, signal,
  );
  if (count(result.total) && count(result.page) && result.page >= 1 && count(result.pageSize) && result.pageSize > 0) {
    return { items: result.items, total: result.total, page: result.page, pageSize: result.pageSize, rentalRecord: result.rentalRecord };
  }
  const history = result.items.filter((item) => item.state === "released" && matchesClientSellerItem(item, search));
  const pageSize = 5;
  const resolvedPage = Math.min(page, Math.max(1, Math.ceil(history.length / pageSize)));
  return { items: history.slice((resolvedPage - 1) * pageSize, resolvedPage * pageSize), total: history.length, page: resolvedPage, pageSize };
}
