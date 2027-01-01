"use client";

import type { MarketGuideResponse } from "./compare";
import { clientStat, shareStat, tokenStat, useMarketData, type NetworkSite } from "./use-market-guide";
import { useWords, type Catalog, type Words } from "../token/common";

const markets = ["token", "share", "client"] as const;
type Market = typeof markets[number];
const stats = { token: tokenStat, share: shareStat, client: clientStat };

export function emptyTokenMarket({ data, error }: { data?: Pick<Catalog, "enabled" | "open" | "models">; error?: string }) {
  return !error && !!data && (!data.enabled || !data.open || data.models.length === 0);
}

export function emptyGuide(guide?: MarketGuideResponse) {
  if (!guide?.token || !guide.share || !guide.client) return false;
  // Smaller daily allowances and whole Shares can still sell without a $30 quote.
  return (!guide.token.open || guide.token.models === 0)
    && (!guide.share.open || (guide.share.offers === 0 && !guide.share.items?.length && !guide.share.trial))
    && guide.client.available === 0;
}

export function MarketNetwork({ market }: { market?: Market }) {
  const { data } = useMarketData<{ sites: NetworkSite[] }>("/v1/market-network", false);
  return networkPanel(data?.sites, market, useWords());
}

export function networkPanel(sites: NetworkSite[] | undefined, market: Market | undefined, w: Words) {
  if (!Array.isArray(sites)) return null;
  const rows = sites.flatMap((site) => {
    const counts = { token: site.token?.models ?? 0, share: site.share?.offers ?? 0, client: site.client?.available ?? 0 };
    const target = market ?? markets.reduce((a, b) => counts[b] > counts[a] ? b : a);
    if (!(counts[target] > 0)) return [];
    const stat = stats[target](site, w, "network");
    return stat ? [{ site, stat, count: counts[target], href: `${site.origin}/${target}-market/` }] : [];
  }).sort((a, b) => b.count - a.count).slice(0, 3);
  if (!rows.length) return null;

  const title = w("其他站现在有货", "In stock on other sites");
  return (
    <section aria-label={title} className="grid min-w-0 gap-1 rounded-xl border border-slate-300 bg-white px-3 py-3 text-left text-sm leading-5 sm:px-4">
      <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{title}</h3>
      <div className="min-w-0 divide-y divide-slate-200">
        {rows.map(({ site, href, stat }) => (
          <a key={site.origin} href={href} target="_blank" rel="noopener"
            className="group flex min-h-11 min-w-0 items-center gap-2 rounded-lg py-2 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            <span className="min-w-0 flex-1 text-slate-700 wrap-anywhere">
              <bdi className="font-semibold text-slate-900">{site.name}</bdi> · {stat}
            </span>
            <span className="shrink-0 font-medium text-accent group-hover:underline">{w("去看看", "Take a look")}</span>
          </a>
        ))}
      </div>
      <p className="text-xs leading-5 text-slate-600">
        {w("每个站的账号、余额和密钥是分开的，要在那个站另外注册。", "Accounts, balances and API keys are separate on each site. Sign up on the site you visit.")}
      </p>
    </section>
  );
}
