"use client";

import { useAuth } from "@/components/auth/auth-provider";
import { markets, publicPages } from "@/lib/public-pages";
import { PublicIntro } from "@/components/layout/public-intro";
import { MarketGuide } from "@/components/market/guide/market-guide";
import { useMarketGuide } from "@/components/market/guide/use-market-guide";
import { useSearchParams } from "next/navigation";
import { Alert } from "@heroui/react";
import { Loader2 } from "lucide-react";
import Link from "next/link";
import { ClientShareMarketProvider } from "./client-share-market";
import { useDashboardFocus } from "./dashboard-focus";
import { ClientBoard } from "@/components/dashboard/client-board";
import { HomeMap } from "@/components/dashboard/home-map";
import { useDashboardData } from "@/components/dashboard/dashboard-data";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { shareMarketHref } from "@/lib/dashboard-nav";

export function ClientsPage() {
  const { data, error, loading, refreshing, refresh } = useDashboardData();
  const guide = useMarketGuide();
  const { t, locale } = useLocaleText();
  const { session, pendingEmail } = useAuth();
  const { target } = useDashboardFocus();
  const mine = useSearchParams().get("tab") === "mine";
  const initialLoading = loading && !data && !error;
  const pendingClients = session?.authenticated ? data?.pendingClients : undefined;

  return (
    <ClientShareMarketProvider onChanged={refresh}>
      <main className="mx-auto grid min-w-0 w-[calc(100%-2rem)] max-w-7xl grid-cols-[minmax(0,1fr)] gap-5 pb-6" aria-busy={refreshing || initialLoading}>
        {pendingEmail === null && <PublicIntro path="/" />}
        <MarketGuide {...guide} />
        {initialLoading ? (
          <div className="flex min-h-48 items-center justify-center gap-2 text-sm text-muted-foreground" role="status">
            <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
            {t("common.loading")}
          </div>
        ) : (
          <>
            {error ? <Alert status="warning">{error}</Alert> : null}
            {session?.authenticated && data && !mine && target?.kind !== "share" && !pendingClients?.length && !data.clients.length && !data.shares?.length ? <section className="flex flex-wrap items-center gap-3 rounded-lg border border-border p-4 text-sm"><h2 className="font-medium">{t("home.empty")}</h2><Link href={shareMarketHref({ workspace: "catalog" })} className="text-primary hover:underline">{t("home.buyShare")}</Link><Link href="/client-market/?view=catalog" className="text-primary hover:underline">{t("home.rentClient")}</Link></section> : null}
            <HomeMap data={data} />
            <ClientBoard
              clients={data?.clients || []}
              pendingClients={pendingClients}
              shares={data?.shares || []}
              shareGuide={guide.data?.share}
              onChanged={refresh}
            />
            {pendingEmail === null && !session?.authenticated && !mine && (
              <nav aria-label={locale === "zh-CN" ? "常用入口" : "Quick links"}
                className="flex flex-wrap justify-center gap-x-5 border-t border-border pt-2">
                {[...markets, "/login/" as const].map(path => (
                  <Link key={path} href={path} className="inline-flex min-h-11 items-center rounded text-sm font-medium text-slate-600 hover:text-accent hover:underline focus-visible:outline-2 focus-visible:outline-ring">
                    {locale === "zh-CN" ? publicPages[path].zhName : publicPages[path].name}
                  </Link>
                ))}
              </nav>
            )}
          </>
        )}
      </main>
    </ClientShareMarketProvider>
  );
}
