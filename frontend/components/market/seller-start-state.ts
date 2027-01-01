import { buildClientInstallCommand } from "@/lib/client-install";
import type { ClientSellerSummary } from "@/lib/client-seller-summary";
import type { OnlineListing } from "@/lib/online-client-market";
import type { SessionStatus } from "@/lib/types";
import { onlineListingDirectlyRentable } from "@/components/dashboard/client-market/host-utils";
import type { Words } from "./token/common";

export type SellerMarket = "token" | "share" | "client";
export type SellerActivity = { hasShares?: boolean; hasListings?: boolean; hasEarnings?: boolean };

// The home guide is anonymous and includes approval-only listings. Count
// directly rentable catalog rows for this viewer, including signed-out visitors.
export function sellerRentalStock(listings: OnlineListing[]) {
  const available = listings.filter((l) => !l.owned && !l.buyerBlockReason && onlineListingDirectlyRentable(l)
    && (l.accessPolicy !== "approval" || l.buyerAction === "rent"));
  return { available: available.length, free: available.filter((l) => l.cyclePriceMinor === 0).length };
}

export function sellerRentalHint(market: SellerMarket, w: Words, tokenOpen: boolean, stock?: ReturnType<typeof sellerRentalStock>) {
  if (market === "client") return null;
  if (market === "share") return tokenOpen ? {
    href: "/token-market/?view=selling",
    text: w("没有 Linux 服务器？可以租一台 Client，在 Token 市场按用量卖。", "No Linux server? You can rent a Client and sell by usage on the Token Market."),
  } : null;
  if (stock?.available === 0) return null;
  const intro = w("没有 Linux 服务器？租一台 Client 放你的账号，也能卖。", "No Linux server? Rent a Client for your account and sell from it.");
  const numbers = stock ? w(
    `现在有 ${stock.available} 台可租${stock.free ? `，${stock.free} 台免费` : ""}。`,
    ` ${stock.available} available now${stock.free ? `, ${stock.free} free` : ""}.`,
  ) : "";
  return { href: "/client-market/?view=catalog&rentable=1", text: intro + numbers };
}

export function sellerStartState(
  market: SellerMarket,
  session: Pick<SessionStatus, "authenticated" | "user"> | null,
  status: ClientSellerSummary | undefined,
  activity: SellerActivity = {},
) {
  const client = market === "client";
  const summary = session?.authenticated ? status : undefined;
  const hasSales = !!(activity.hasListings || activity.hasEarnings ||
    (market === "token" && summary?.hasTokenListings) ||
    (client && (summary?.listed || summary?.rented || summary?.history)));
  // Even ineligible Shares belong in the market's regular list with the reasons.
  if (hasSales || (!client && (activity.hasShares || summary?.shareCount)) || (session?.authenticated && !summary))
    return { hasSales, start: null };

  const steps = client ? (["install", "price"] as const) : (["install", "share", "price"] as const);
  const email = session?.authenticated && session.user?.email.trim();
  const rented = market === "token" ? summary?.rentedClients ?? [] : [];
  const current = summary?.onlineClients || rented.length ? 1 : 0;
  const pendingClients = current === 0 ? summary?.pendingClients ?? [] : [];
  const offline = current === 0 && !!summary?.ownedClients && !pendingClients.length;
  const clients: (ClientSellerSummary["clients"][number] & { tenant?: boolean })[] = [
    ...rented.map((c) => ({ ...c, tenant: true })), ...(summary?.clients ?? []),
  ];
  return {
    hasSales,
    start: {
      market, steps, current, offline, pendingClients,
      command: current === 0 && email && (!summary?.ownedClients || pendingClients.length) ? buildClientInstallCommand({ ownerEmail: email }) : undefined,
      clients,
      showRentalHint: !client && current === 0 && !offline && !pendingClients.length,
    },
  };
}
