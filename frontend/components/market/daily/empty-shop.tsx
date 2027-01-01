"use client";

import type { ReactNode } from "react";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import type { PublicProviderIdentity } from "@/lib/types";
import { replaceCurrentSearch } from "@/lib/url-search";
import { cn } from "@/lib/utils";
import { tokenStat, useMarketGuide } from "../guide/use-market-guide";
import { MarketNetwork } from "../guide/market-network";
import { heading } from "../token/common";
import { card, choice, chosen, label, other, sub, useWords } from "./common";
import { shareAlertText, type shareAlertCriteria } from "./shop-summary";

const link = "rounded text-left font-medium text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";
const row = "flex min-w-0 gap-1.5 overflow-x-auto";

export function EmptyShop({
  criteria, families, name, amounts, change, actions, remind, recruiting, openPools,
}: {
  criteria: ReturnType<typeof shareAlertCriteria>;
  families: { key: string; identity?: PublicProviderIdentity }[];
  name: (key: string) => string;
  amounts: number[];
  change: (provider: string, daily?: number) => void;
  actions: ReactNode;
  remind: ReactNode;
  recruiting: number;
  openPools: () => void;
}) {
  const w = useWords();
  const { data } = useMarketGuide(false);
  const token = tokenStat(data, w, "share");
  const provider = criteria.provider ?? "";
  const daily = criteria.whole ? undefined : criteria.dailyUsd;
  const pick = (family: string, amount?: number) => {
    change(family, amount);
    // Login remounts the shop. Reuse the alert link's fields for it and for reloads.
    replaceCurrentSearch((query) => {
      if (query.has("intent") || query.has("buy")) return;
      if (family) query.set("family", family);
      else query.delete("family");
      if (amount === undefined) {
        query.set("whole", "1");
        query.delete("dailyUsd");
      } else {
        query.set("dailyUsd", String(amount));
        query.delete("whole");
      }
    });
  };

  return (
    <div className="grid min-w-0 gap-3">
      <div className="flex min-w-0 items-center gap-2">
        <h2 className={cn(heading, "mr-auto")}>{w("每日额度", "Daily quota")}</h2>
        {actions}
      </div>
      <section className={cn(card, "grid gap-4 sm:gap-5")} aria-labelledby="empty-shop-title">
        <div className="grid gap-1">
          <h3 id="empty-shop-title" className="text-lg font-semibold text-slate-900">
            {w("现在没有人出租每日额度", "Nobody is renting out daily quota right now")}
          </h3>
          <p className="text-sm leading-5 text-slate-600">
            {w("每日额度是按天重置的包月用量。有货时可以在这里直接买。", "Daily quota is a monthly allowance that resets each day. You can buy it here when it’s available.")}
          </p>
        </div>
        {token || recruiting > 0 ? (
          <div className="flex min-w-0 flex-col items-start gap-1 text-sm leading-5 lg:flex-row lg:flex-wrap lg:items-center lg:gap-x-4">
            <h4 className={label}>{w("现在就能用", "Available now")}</h4>
            {token && <a className={link} href="/token-market/">
              {w(`Token 市场 · ${token}，用多少付多少`, `Token Market · ${token} · Pay as you go`)}
            </a>}
            {recruiting > 0 && <button type="button" className={cn(link, "min-h-9")} onClick={openPools}>
              {w(`${recruiting} 个拼团正在凑人，凑够才扣款`, `${recruiting === 1 ? "1 group is" : `${recruiting} groups are`} looking for buyers. Pay only if the group fills.`)}
            </button>}
          </div>
        ) : null}
        <MarketNetwork market="share" />
        <div className="grid min-w-0 gap-2 border-t border-slate-200 pt-3">
          <h4 className={label}>{w("有货时通知我", "Notify me when available")}</h4>
          <div role="group" aria-label={w("供应商", "Provider")} className={row}>
            <button type="button" aria-pressed={!provider} className={cn(choice, provider ? other : chosen)} onClick={() => pick("", daily)}>
              {w("全部", "All")}
            </button>
            {families.map(({ key, identity }) => (
              <button key={key} type="button" aria-pressed={provider === key} className={cn(choice, provider === key ? chosen : other)} onClick={() => pick(key, daily)}>
                <span aria-hidden className="inline-flex"><ShareProviderLogo provider={{ providerIdentity: identity, providerName: name(key) }} size={14} /></span>
                {name(key)}
              </button>
            ))}
          </div>
          <div role="group" aria-label={w("每日额度", "Daily quota")} className={row}>
            {amounts.map((amount) => (
              <button key={amount} type="button" aria-pressed={daily === amount} className={cn(choice, daily === amount ? chosen : other)} onClick={() => pick(provider, amount)}>
                ${amount}
              </button>
            ))}
            <button type="button" aria-pressed={criteria.whole} className={cn(choice, criteria.whole ? chosen : other)} onClick={() => pick(provider)}>
              {w("整租", "Whole Share")}
            </button>
          </div>
          <p aria-live="polite" className="text-sm leading-5 text-slate-700 wrap-anywhere">{shareAlertText(criteria, name, w)}</p>
          {remind}
        </div>
        <p className={sub}>
          {w("有用不完的订阅？", "Have spare subscription quota? ")}
          <a href="?view=selling" className={link}>{w("可以按天出租", "Rent it out by the day")}</a>
        </p>
      </section>
    </div>
  );
}
