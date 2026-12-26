"use client";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { authFetch } from "@/lib/auth";
import { parseJson } from "@/lib/api";
import { useWords } from "@/components/market/token/common";
import { alertCriteriaText, type AlertCriteria, type AlertMarket, type AlertTextNames } from "./messages";

type DemandItem = { criteria: AlertCriteria; people: number };

/**
 * Anonymous aggregate demand for the seller: counts and conditions only,
 * never who. Takes no space at all while nobody waits.
 */
export function BuyersWaiting({
  market,
  version = 0,
  names,
}: {
  market: AlertMarket;
  /** Bump to refetch after the seller's own changes. */
  version?: number;
  names?: AlertTextNames;
}) {
  const w = useWords();
  const { session } = useAuth();
  const [items, setItems] = React.useState<DemandItem[]>([]);
  const [more, setMore] = React.useState(false);
  React.useEffect(() => {
    if (!session?.authenticated) return;
    let live = true;
    (async () => {
      try {
        const data = await parseJson<{ items: DemandItem[] }>(
          await authFetch(`/v1/market-alerts/demand?market=${market}`, { cache: "no-store" }),
        );
        if (live) setItems(Array.isArray(data.items) ? data.items : []);
      } catch {
        /* Demand is a hint, never a blocker. */
      }
    })();
    return () => {
      live = false;
    };
  }, [session?.authenticated, market, version]);

  if (!session?.authenticated || !items.length) return null;
  const shown = more ? items : items.slice(0, 5);
  const rest = items.length - 5;
  return (
    <section aria-label={w("买家在等", "Buyers are waiting")} className="grid min-w-0 gap-1.5 rounded-xl border border-input bg-white px-4 py-3 text-sm shadow-sm">
      <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">
        {w("买家在等", "Buyers are waiting")}
        <span className="ml-1.5 tabular-nums text-slate-400">{items.length}</span>
      </h3>
      <ul className="grid gap-1">
        {shown.map((item, index) => (
          <li key={index} className="flex min-w-0 flex-wrap items-baseline gap-x-2 text-slate-700">
            <span className="min-w-0 [overflow-wrap:anywhere]">{alertCriteriaText(market, item.criteria, w, names)}</span>
            <span className="shrink-0 tabular-nums text-slate-500">
              {item.people === 1 ? w("· 1 人", "· 1 person") : w(`· ${item.people} 人`, `· ${item.people} people`)}
            </span>
          </li>
        ))}
      </ul>
      {!more && rest > 0 ? (
        <button type="button" className="justify-self-start text-xs font-medium text-accent hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => setMore(true)}>
          {w(`还有 ${rest} 条`, `${rest} more`)}
        </button>
      ) : null}
    </section>
  );
}
