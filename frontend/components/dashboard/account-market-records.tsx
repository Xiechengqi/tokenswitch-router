"use client";

import * as React from "react";
import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { ArrowUpRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { emptyListingMarkets } from "@/lib/account-market-records";
import { getShareMarketOwnedListings } from "@/lib/api";
import { ACCOUNT_MARKET_FILTERS, accountMarketFilter, clientMarketMineHref, DASHBOARD_TOKEN_MARKET_PATH, shareMarketHref, type AccountMarketFilter } from "@/lib/dashboard-nav";
import { replaceCurrentSearch } from "@/lib/url-search";
import { cn } from "@/lib/utils";
import { AccountClientSection, useClientListings } from "./account-client-section";
import { AccountDailyListings, useDailyListings } from "./account-daily-listings";
import { AccountInlineLoading, AccountSectionError } from "./account-section";
import { AccountShareSection } from "./account-share-section";
import { AccountTokenListings, useTokenListings } from "./account-token-listings";
import { useAccountListingRead } from "./use-account-listing-read";

const markets = {
  share: { title: "account.listings.shareSection", href: shareMarketHref({ workspace: "selling" }) },
  token: { title: "account.listings.tokenSection", href: `${DASHBOARD_TOKEN_MARKET_PATH}?view=selling` },
  client: { title: "account.listings.clientSection", href: clientMarketMineHref() },
  legacy: { title: "account.listings.legacySection", href: shareMarketHref({ workspace: "selling", seats: true }) },
} as const;
const link = "inline-flex h-9 shrink-0 items-center gap-1 rounded text-sm font-medium text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

export function AccountMarketRecords({ actor }: { actor: string }) {
  const { t } = useLocaleText();
  const params = useSearchParams();
  const [market, setMarket] = React.useState(() => accountMarketFilter(params.get("market")));
  const [focus, setFocus] = React.useState(() => params.get("focus"));
  const select = (next: AccountMarketFilter) => {
    setMarket(next);
    setFocus(null);
    replaceCurrentSearch((query) => {
      if (next === "all") query.delete("market");
      else query.set("market", next);
      query.delete("focus");
    });
  };

  return (
    <div className="grid min-w-0 gap-5">
      <div role="group" aria-label={t("account.market.filter")} className="grid grid-cols-2 gap-1 sm:flex sm:flex-wrap">
        {ACCOUNT_MARKET_FILTERS.map(id => (
          <button key={id} type="button" aria-pressed={market === id} onClick={() => select(id)}
            className={cn("h-9 rounded-lg px-2.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
              market === id ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900")}>
            {t(`account.market.filter.${id}`)}
          </button>
        ))}
      </div>
      <Listings key={market} actor={actor} market={market} focus={focus} />
    </div>
  );
}

function Listings({ actor, market, focus }: { actor: string; market: AccountMarketFilter; focus: string | null }) {
  const { t } = useLocaleText();
  const show = (id: AccountMarketFilter) => market === "all" || market === id;
  const share = useDailyListings(show("share"));
  const token = useTokenListings(show("token"));
  const client = useClientListings(show("client") ? actor : undefined, market === "client" ? focus : null);
  const seats = useAccountListingRead(show("share") ? getShareMarketOwnedListings : null);
  const legacy = { ...seats, count: seats.data?.listings?.length, error: seats.error || (seats.data && !Array.isArray(seats.data.listings)) };
  const reads = { share, token, client, legacy };
  const empty = emptyListingMarkets({
    ...reads,
    client: { count: client.count, error: client.error || client.history.error || client.terminations.error },
  });

  function section(id: keyof typeof markets, children: React.ReactNode) {
    const { title, href } = markets[id];
    const { count, error, retry } = reads[id];
    const blank = empty.includes(id);
    if (empty.includes("all")) return id === "client" ? children : null;
    if (id === "legacy" && !count && !error) return null;
    if (!show(id === "legacy" ? "share" : id)) return null;
    return (
      <section aria-labelledby={title} className="grid min-w-0 gap-2 border-t border-slate-200 pt-5 first:border-0 first:pt-0">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3 id={title} className="text-xs font-semibold uppercase tracking-wide text-slate-500">
            {t(title)}{count ? <span className="ml-1.5 tabular-nums text-slate-400">{count}</span> : null}
          </h3>
          {blank && <span className="text-xs text-slate-500">{t("account.share.providerEmpty")}</span>}
          <Link className={cn(link, "ml-auto")} href={href}>
            {t(blank ? "account.listings.sell" : "account.listings.manage")}<ArrowUpRight className="size-3.5" aria-hidden />
          </Link>
        </div>
        {error ? <AccountSectionError message={t("account.market.unavailable")} onRetry={retry} />
          : count == null ? <AccountInlineLoading /> : null}
        {children}
      </section>
    );
  }

  return (
    <div className="grid min-w-0 gap-5 [&_.button--sm]:h-9 [&_.button--sm]:outline-offset-[-2px]">
      {empty.includes("all") && (
        <div className="rounded-md border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-500">
          {t("account.share.providerEmpty")}
          <div className="mt-1 flex flex-wrap justify-center gap-x-4">
            {(["share", "token", "client"] as const).map(id => (
              <Link key={id} href={markets[id].href} className={link}>{t(`account.market.filter.${id}`)}<ArrowUpRight aria-hidden className="size-3.5" /></Link>
            ))}
          </div>
        </div>
      )}
      {section("share", share.count ? <AccountDailyListings offers={share.rows} /> : null)}
      {section("token", token.count ? <AccountTokenListings listings={token} /> : null)}
      {section("client", <AccountClientSection listings={client} />)}
      {section("legacy", !!legacy.count && seats.data && <AccountShareSection listings={seats.data.listings} focusId={market === "share" ? focus : null} />)}
    </div>
  );
}
