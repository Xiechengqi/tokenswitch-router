"use client";

import { Alert } from "@heroui/react";
import { useSearchParams } from "next/navigation";
import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { lazyModule } from "@/components/common/lazy-module";
import { PageSkeleton } from "@/components/common/page-skeleton";
import { useDaily, useWords } from "@/components/market/daily/common";
import type { Catalog } from "@/components/market/daily/model";
import { isSeatLink } from "@/components/market/daily/route";
import { DailyMarket } from "@/components/market/daily/workspace";
import { useLoginContextKey } from "@/lib/use-login-context";

const [ShareMarketWorkspace] = lazyModule<{ seatsRetired: boolean }>(
  async () => (await import("./share-market/share-market-workspace")).ShareMarketWorkspace,
  { fallback: <PageSkeleton />, regions: ["market", "share-market", "clients", "client-market", "account", "providers", "other"] },
);

/** Daily quota once it is on sale, seats until then and for whoever still has
 * one. An administrator reaches the new pages before the switch is on. */
export function ShareMarketPage() {
  const w = useWords();
  const { session, loading } = useAuth();
  const actor = useLoginContextKey();
  const params = new URLSearchParams(useSearchParams().toString());
  const [version, refresh] = React.useReducer((n: number) => n + 1, 0);
  const catalog = useDaily<Catalog>("catalog", version, 20_000);
  const seats = isSeatLink(params);
  const selling = !!catalog.data?.policy.salesEnabled;
  const owner = !!session?.authenticated && !!session.isAdmin;
  if (!seats && !catalog.data && !catalog.error) return <PageSkeleton />;
  if (!seats && (selling || (owner && params.get("view") === "manage")))
    return <DailyMarket key={actor} catalog={{ ...catalog, refresh }} params={params} />;
  return (
    <>
      {selling ? (
        <div className="mx-auto mb-4 w-full max-w-7xl px-1">
          <Alert status="default">
            <p>
              {w("这里是旧车位，不再新增。空闲的还能租，按原来的规则用到结束。", "These are the old seats. No new ones are added. Free seats can still be rented under their old rules.")}{" "}
              <a className="font-medium underline" href="/share-market/">{w("去新的 Share 市场", "Go to the Share Market")}</a>
            </p>
          </Alert>
        </div>
      ) : owner && catalog.data ? (
        <div className="mx-auto mb-4 w-full max-w-7xl px-1">
          <Alert status="default">
            <p>
              {w("按每日额度购买的新 Share 市场已就绪，还没有开启。", "The new market for daily quota is ready but not switched on.")}{" "}
              <a className="font-medium underline" href="/share-market/?view=manage">{w("查看并开启", "Review and switch on")}</a>
            </p>
          </Alert>
        </div>
      ) : null}
      <ShareMarketWorkspace seatsRetired={selling || (!catalog.data && catalog.loading)} />
    </>
  );
}
