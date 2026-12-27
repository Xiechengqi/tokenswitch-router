import { buildClientInstallCommand } from "@/lib/client-install";
import type { ClientSellerSummary } from "@/lib/client-seller-summary";
import type { SessionStatus } from "@/lib/types";

export type SellerMarket = "token" | "share" | "client";
export type SellerActivity = { hasShares?: boolean; hasListings?: boolean; hasEarnings?: boolean };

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
  const current = summary?.onlineClients ? 1 : 0;
  const pendingClients = current === 0 ? summary?.pendingClients ?? [] : [];
  const offline = !!summary?.ownedClients && !summary.onlineClients && !pendingClients.length;
  return {
    hasSales,
    start: {
      market, steps, current, offline, pendingClients,
      command: email && (!summary?.ownedClients || pendingClients.length) ? buildClientInstallCommand({ ownerEmail: email }) : undefined,
      clients: summary?.clients ?? [],
    },
  };
}
