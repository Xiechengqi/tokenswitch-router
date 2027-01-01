"use client";

import { useAuth } from "@/components/auth/auth-provider";
import { markets, publicPages } from "@/lib/public-pages";
import { PublicIntro } from "@/components/layout/public-intro";
import { MarketGuide } from "@/components/market/guide/market-guide";
import { useMarketGuide } from "@/components/market/guide/use-market-guide";
import { GUIDE_SEED_MS, seededMarketGuide } from "@/lib/market-guide-seed";
import { guideTrials } from "@/components/market/guide/trials";
import { useSearchParams } from "next/navigation";
import { useCallback, useEffect, useRef, useState } from "react";
import { Alert } from "@heroui/react";
import { Loader2 } from "lucide-react";
import Link from "next/link";
import { ClientShareMarketProvider } from "./client-share-market";
import { ClientBoard } from "@/components/dashboard/client-board";
import { personalClients } from "./board-share-view";
import { HomeMap, HomeMapPlaceholder } from "@/components/dashboard/home-map";
import { SetupCheck } from "./setup-check";
import { useDashboardData } from "@/components/dashboard/dashboard-data";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { shareLimitsId } from "@/lib/dashboard-nav";
import { useLoginContextKey } from "@/lib/use-login-context";
import type { MineInfo } from "./home-mine";
import { HomeMine } from "./lazy-board";
import { readMine, rememberHomeFrame } from "./home-mine-preview";

function HomeStart({ actor, userId, signedIn, intro, guide, info, publish, trials, showPlan }: {
  actor: string; userId?: string; signedIn: boolean; intro: boolean; guide: ReturnType<typeof useMarketGuide>;
  info?: MineInfo; publish: (info: MineInfo) => void; trials?: MineInfo["trials"]; showPlan: boolean;
}) {
  // Known before the session is confirmed, so a reload does not move the page.
  const [last] = useState(() => readMine(actor));
  const [expired, setExpired] = useState(false);
  const display = expired ? guide : seededMarketGuide(guide);
  useEffect(() => {
    if (guide.data || !display.data) return;
    const timer = window.setTimeout(() => setExpired(true), GUIDE_SEED_MS - performance.now());
    return () => window.clearTimeout(timer);
  }, [display.data, guide.data]);
  const waiting = signedIn && !!last && !info?.ready;
  const hasMine = signedIn && (info?.visible || (waiting && !last.firstCall));
  const visible = hasMine || waiting || (signedIn && info?.firstCall);
  return (
    <>
      <div className={visible ? "grid min-w-0" : "contents"} style={waiting ? { minHeight: last.height } : undefined}>
        {waiting && !info?.visible && <div aria-hidden="true" className="rounded-xl border border-slate-200 bg-white shadow-sm" />}
        {userId && <HomeMine userId={userId} guide={guide} publish={publish} />}
      </div>
      {intro && <PublicIntro path="/" />}
      <MarketGuide {...display} hasMine={hasMine} showPlan={showPlan} spare={info?.spare}
        trials={!signedIn && display.data !== guide.data ? guideTrials(display.data) : trials} />
    </>
  );
}

export function ClientsPage() {
  const { data, error, loading, refreshing, refresh, stale } = useDashboardData();
  const guide = useMarketGuide();
  const { t, locale } = useLocaleText();
  const { session, pendingEmail, loading: authLoading } = useAuth();
  const actor = useLoginContextKey();
  const [report, setReport] = useState<{ actor: string; info: MineInfo }>();
  const publish = useCallback((info: MineInfo) => setReport({ actor, info }), [actor]);
  const info = report?.actor === actor ? report.info : undefined;
  const userId = session?.authenticated ? session.user?.id : undefined;
  const signedIn = authLoading || !!userId;
  const trials = signedIn ? info?.trials : guideTrials(guide.data);
  const showPlan = !authLoading && (!session?.authenticated || (
    !!data?.clients && !!session.user?.email && personalClients(data.clients, session.user.email, []).count === 0
  ));
  const params = useSearchParams();
  const mine = params.get("tab") === "mine";
  const initialLoading = loading && !data && !error;
  const pendingClients = session?.authenticated ? data?.pendingClients : undefined;

  useEffect(() => {
    if (authLoading || !userId || !info?.ready || !data || error || stale || !guide.settled) return;
    // The balance and the bell arrive a little after the page.
    const timer = window.setTimeout(rememberHomeFrame, 1_000);
    return () => window.clearTimeout(timer);
  }, [authLoading, userId, info, data, error, stale, guide.settled, guide.data, params]);

  const promptedLimitsId = useRef<string | null>(null);
  useEffect(() => {
    if (authLoading || session?.authenticated) return;
    // ClientBoard consumes limits in the live URL after sign-in.
    const id = shareLimitsId(window.location.search);
    if (!id || promptedLimitsId.current === id) return;
    promptedLimitsId.current = id;
    window.dispatchEvent(new Event("router-open-login"));
  }, [authLoading, session?.authenticated, params]);

  return (
    <ClientShareMarketProvider onChanged={refresh}>
      <main className="mx-auto grid min-w-0 w-[calc(100%-2rem)] max-w-7xl grid-cols-[minmax(0,1fr)] gap-5 pb-6" aria-busy={refreshing || initialLoading}>
        {!authLoading && <SetupCheck home session={session} />}
        <HomeStart key={actor} actor={actor} userId={userId} signedIn={signedIn} intro={pendingEmail === null}
          guide={guide} info={info} publish={publish} trials={trials} showPlan={showPlan} />
        {initialLoading ? (
          <>
            <HomeMapPlaceholder />
            <div className="flex min-h-dvh items-center justify-center gap-2 text-sm text-muted-foreground" role="status">
              <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
              {t("common.loading")}
            </div>
          </>
        ) : (
          <>
            {error ? <Alert status="warning">{error}</Alert> : null}
            <HomeMap data={data} />
            <ClientBoard
              clients={data?.clients || []}
              pendingClients={pendingClients}
              shares={data?.shares || []}
              guide={guide}
              tokenTrial={trials?.token}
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
