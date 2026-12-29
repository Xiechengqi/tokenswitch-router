"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { money2, sum, useData, useWords, type Ledger, type Supply } from "@/components/market/token/common";
import type { ScheduleFeed } from "@/components/market/token/schedule";
import { isListed, lead, supplyGroups, supplyState } from "@/components/market/token/supply-state";
import { AccountSectionError } from "./account-section";

export function useTokenListings(enabled: boolean) {
  const w = useWords();
  const [version, retry] = React.useReducer(n => n + 1, 0);
  const { data, error, loading } = useData<ScheduleFeed & { items: Supply[] }>(enabled ? "me/supply" : null, version, 60_000);
  const valid = Array.isArray(data?.items);
  const rows = [...supplyGroups(valid ? data : undefined).values()].filter(isListed).map(list => {
    const s = lead(list);
    return { shareId: s.shareId, name: s.name && !s.name.includes("@") ? s.name : s.subdomain, ...supplyState(w, s.reason, s) };
  }).sort((a, b) => Number(!!b.fix) - Number(!!a.fix));
  return { rows, count: valid ? rows.length : undefined, error: error || (enabled && !loading && !valid), retry };
}

export function AccountTokenListings({ listings }: { listings: ReturnType<typeof useTokenListings> }) {
  const { t } = useLocaleText();
  const [version, retry] = React.useReducer(n => n + 1, 0);
  const { data, error, loading } = useData<Ledger>("me/earnings?summaryOnly=true", version, 60_000);
  const summary = !error && Array.isArray(data?.summary) ? data.summary : undefined;
  const income = (id: string) => {
    const rows = summary?.filter(row => row.shareId === id);
    // Read, and nothing sold yet: that is zero, as on the selling page.
    return rows?.every(row => /^-?\d+$/.test(row.todayUnits)) ? money2(sum(rows, "todayUnits")) : "—";
  };

  return (
    <>
      <p className="text-xs text-slate-600">{t("account.market.tokenBuyers")}</p>
      {(!summary && !loading || error) && <AccountSectionError message={t("account.market.earningsUnavailable")} onRetry={retry} />}
      <div className="min-w-0 overflow-hidden rounded-lg border border-slate-300 bg-card">
        <table className="w-full table-fixed text-left text-sm" aria-label={t("account.listings.tokenSection")}>
          <thead className="bg-muted/60 text-xs text-muted-foreground">
            <tr>
              <th scope="col" className="px-2 py-2 font-medium sm:px-3">{t("account.market.col.share")}</th>
              <th scope="col" className="w-2/5 px-2 py-2 font-medium sm:px-3">{t("account.market.col.status")}</th>
              <th scope="col" className="w-24 px-2 py-2 text-right font-medium sm:w-36 sm:px-3">{t("account.market.col.netToday")}</th>
            </tr>
          </thead>
          <tbody className="wrap-anywhere">
            {listings.rows.map(row => (
              <tr key={row.shareId} className="border-t border-border">
                <td className="px-2 py-2.5 font-medium sm:px-3">{row.name}</td>
                <td className="px-2 py-2.5 sm:px-3">
                  {row.label}
                  {row.fix && <p className="mt-1 text-xs leading-5 text-amber-800">{row.fix}</p>}
                </td>
                <td className="px-2 py-2.5 text-right tabular-nums sm:px-3">{income(row.shareId)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}
