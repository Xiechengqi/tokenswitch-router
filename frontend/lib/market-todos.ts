import { poolParams } from "@/components/market/daily/route";
import { authFetch } from "@/lib/auth";
import { parseJson } from "@/lib/api";
import { clientTerminationHref } from "@/lib/client-termination";
import { buildDashboardHref, DASHBOARD_SHARE_MARKET_PATH, PROVIDER_ACCESS_HREF, shareDailyHref, voucherMarketHref } from "@/lib/dashboard-nav";
import { financeDeskHref } from "@/lib/finance-navigation";
import type { MarketProviderHold } from "@/lib/market-wallet-api";
import { walletTopupHref } from "@/lib/market-wallet-money";

export const consequence = {
  access_request: "access",
  client_respond: "waiver",
  daily_confirm: "ends",
  daily_short: "pause",
  lease_short: "pause",
  owner_claims: "waiting",
  owner_prices: "prices",
  owner_supplier_prices: "supplierPrices",
  owner_sources: "sources",
  owner_share_termination: "waiver",
  owner_terminations: "waiting",
  owner_vouchers: "waiting",
  pool_bind: "pool",
  share_claim: "refund",
  share_respond: "waiver",
  token_claim: "refund",
  voucher_deliver: "dispute",
  voucher_late: "late",
  voucher_pay: "cancel",
} as const;

export type MarketTodo = {
  kind: keyof typeof consequence;
  market: "share" | "token" | "client" | "voucher" | "wallet";
  objectId: string;
  label: string;
  deadlineMs?: number;
  amountUnits?: string;
  count?: number;
};
export type MarketTodos = { items: MarketTodo[]; total: number };

export async function getMarketTodos(): Promise<MarketTodos> {
  const result = await parseJson<MarketTodos>(await authFetch("/v1/market-todos", { cache: "no-store" }));
  return parseMarketTodos(result);
}

export function parseMarketTodos(result: MarketTodos): MarketTodos {
  if (!Number.isSafeInteger(result?.total) || result.total < 0 || !Array.isArray(result.items)) throw new Error("Invalid market todos");
  const items = result.items.filter(item => {
    if (typeof item?.kind !== "string") throw new Error("Invalid market todo");
    if (!Object.hasOwn(consequence, item.kind)) return false;
    if (typeof item.objectId !== "string" || typeof item.label !== "string"
      || (item.amountUnits != null && !/^\d+$/.test(item.amountUnits))) throw new Error("Invalid market todo");
    return true;
  });
  return { items, total: Math.max(items.length, result.total - (result.items.length - items.length)) };
}

type BadgeItem = { createdAt: string; readAt: string | null; ended?: boolean };

export function notificationBadge(total: number, unread: number, items: BadgeItem[] = [], seenAt = 0) {
  if (total > 0) return total > 99 ? "99+" : String(total);
  if (!unread) return null;
  return !seenAt || items.some(item => !item.readAt && !item.ended && Date.parse(item.createdAt) > seenAt) ? "dot" : null;
}

export function latestNotificationTime(previous: number, items: BadgeItem[]) {
  return items.reduce((latest, item) => Math.max(latest, Date.parse(item.createdAt)), previous);
}

// Keep the same per-account boundary in this page if browser storage is blocked.
const seenByUser = new Map<string, number>();
export function notificationSeenAt(userId: string, opened: BadgeItem[], storage: () => Pick<Storage, "getItem" | "setItem"> = () => localStorage) {
  const key = `tokenswitch_notification_seen_${userId}`;
  let latest = latestNotificationTime(seenByUser.get(userId) ?? 0, opened);
  try {
    const store = storage();
    const saved = Number(store.getItem(key));
    if (Number.isFinite(saved) && saved > latest) latest = saved;
    else if (latest > 0 && latest !== saved) store.setItem(key, String(latest));
  } catch { /* The in-page value still applies. */ }
  seenByUser.set(userId, latest);
  return latest;
}

export const sellerClaimHref = (market: "share" | "token", id: string) =>
  `/${market}-market/?view=selling&claim=${encodeURIComponent(id)}`;
export const shareTerminationHref = (id: string) => `/share-market/?terminationId=${encodeURIComponent(id)}`;

export const accessRequestHref = (id: string) => `${PROVIDER_ACCESS_HREF}#access-request-${encodeURIComponent(id)}`;

const ownerClaimsHref = (market: "share" | "token") =>
  market === "token" ? "/token-market/?view=manage&tab=risk#tm-claims" : "/share-market/?view=manage#daily-claims-0";

/** Where the owner handles one of a seller's holds. */
export function ownerHoldHref({ reasonKind, market }: Pick<MarketProviderHold, "reasonKind" | "market">) {
  if (reasonKind === "dispute") return financeDeskHref("disputes");
  if (reasonKind === "claim" && market) return ownerClaimsHref(market);
  if (reasonKind === "review") return "/token-market/?view=manage&tab=risk";
}

export function todoHref({ kind, market, objectId: id, amountUnits }: MarketTodo): string {
  switch (kind) {
    case "share_claim": return sellerClaimHref("share", id);
    case "token_claim": return sellerClaimHref("token", id);
    case "voucher_pay": return voucherMarketHref({ view: "mine", order: id });
    case "voucher_late":
    case "voucher_deliver": return voucherMarketHref({ view: "selling", order: id });
    case "access_request": return accessRequestHref(id);
    case "pool_bind": return buildDashboardHref(DASHBOARD_SHARE_MARKET_PATH, poolParams(id));
    case "daily_confirm": return shareDailyHref("mine", id);
    case "daily_short":
    case "lease_short": return walletTopupHref(amountUnits ?? "0", kind === "daily_short" ? shareDailyHref("mine") : "");
    case "owner_claims": return ownerClaimsHref(market === "token" ? "token" : "share");
    case "owner_supplier_prices": return "/settings/?section=model_prices&status=unpriced";
    case "owner_prices": return "/token-market/?view=manage&tab=settings#tm-products";
    case "owner_sources": return "/token-market/?view=manage&tab=settings#tm-custom";
    case "owner_vouchers": return voucherMarketHref({ view: "manage" });
    case "owner_terminations": return financeDeskHref("client-terminations");
    case "client_respond": return clientTerminationHref(id);
    case "share_respond":
    case "owner_share_termination": return shareTerminationHref(id);
  }
}
