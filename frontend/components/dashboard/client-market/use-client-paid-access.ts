"use client";
/*
 * Who may rent the seller's paid Clients: anyone who pays, or only buyers the
 * seller approves. One setting per seller, shared by every paid listing.
 */
import * as React from "react";
import { getMarketAccessDashboard, updateMarketAccessPolicy } from "@/lib/api";
import type { MarketAccessDashboard } from "@/lib/types";
import type { ListingTermsDraft } from "./client-listing-terms-draft";

type ClientPaidAccessPolicy = { accessPolicy: ListingTermsDraft["accessPolicy"]; revision: number };

function paidAccessFrom(dashboard: MarketAccessDashboard): ClientPaidAccessPolicy | null {
  const policy = dashboard.policies.find((item) => item.productKind === "client_host" && item.pricingKind === "paid");
  return policy
    ? { accessPolicy: policy.mode === "whitelist" ? "approval" : "open", revision: policy.revision }
    : null;
}

/** Unavailable data hides the control, never blocks listing. */
export function useClientPaidAccessPolicy(enabled = true) {
  const [policy, setPolicy] = React.useState<ClientPaidAccessPolicy | null>(null);
  const reload = React.useCallback(async () => {
    try {
      const next = paidAccessFrom(await getMarketAccessDashboard());
      setPolicy(next);
      return next;
    } catch {
      setPolicy(null);
      return null;
    }
  }, []);
  React.useEffect(() => {
    if (enabled) void reload();
  }, [enabled, reload]);
  const save = React.useCallback(async (accessPolicy: ClientPaidAccessPolicy["accessPolicy"]) => {
    if (!policy) throw new Error("access policy unavailable");
    if (policy.accessPolicy === accessPolicy) return policy;
    const dashboard = await updateMarketAccessPolicy("client_host", "paid", {
      mode: accessPolicy === "open" ? "blacklist" : "whitelist",
      riskAcknowledged: accessPolicy === "open",
      expectedRevision: policy.revision,
    });
    const next = paidAccessFrom(dashboard) ?? { accessPolicy, revision: policy.revision + 1 };
    setPolicy(next);
    return next;
  }, [policy]);
  return { policy, reload, save };
}
