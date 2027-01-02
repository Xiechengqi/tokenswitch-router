"use client";

import * as React from "react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ServiceDisputeCard } from "@/components/market/service-dispute";
import { WALLET_DISPUTES_ID } from "@/lib/dashboard-nav";
import { getMarketServiceDisputes, type DisputeSide, type MarketProviderFinance, type MarketServiceDispute, type MarketWallet } from "@/lib/market-wallet-api";
import { moneyErrorText } from "@/lib/money-errors";
import { useHashScroll } from "@/lib/use-hash-scroll";

export function MarketServiceDisputesList({ side, refresh, children }: {
  side: DisputeSide;
  refresh: MarketWallet | MarketProviderFinance;
  children?: (items: MarketServiceDispute[]) => React.ReactNode;
}) {
  const { t } = useLocaleText();
  const [items, setItems] = React.useState<MarketServiceDispute[]>([]);
  const [error, setError] = React.useState<unknown>();
  // A summary poll started before a submission must not restore the empty form.
  const generation = React.useRef(0);

  React.useEffect(() => {
    const seq = ++generation.current;
    getMarketServiceDisputes(side).then(next => {
      if (seq !== generation.current) return;
      setItems(Array.isArray(next) ? next : []);
      setError(undefined);
    }).catch(cause => { if (seq === generation.current) setError(cause); });
    return () => { generation.current++; };
  }, [side, refresh]);

  const saved = (updated: MarketServiceDispute) => {
    generation.current++;
    setError(undefined);
    setItems(previous => previous.map(item => item.id === updated.id ? updated : item));
  };
  const buyer = side === "buyer";
  const visible = items.length > 0 || !!error;
  useHashScroll(WALLET_DISPUTES_ID, buyer && visible);
  const Heading = buyer ? "h2" : "h4";
  const title = `market-${side}-disputes-title`;
  return <>
    {children?.(items)}
    {visible ? <section id={buyer ? WALLET_DISPUTES_ID : undefined} aria-labelledby={title} className={buyer
      ? "grid min-w-0 scroll-mt-20 gap-3 rounded-xl border border-border bg-card p-5"
      : "grid min-w-0 gap-2 border-t border-slate-200 pt-5"}>
      <div className="flex min-w-0 items-center gap-1">
        <Heading id={title} className="text-xs font-semibold uppercase tracking-wide text-slate-500">
          {t("marketWallet.disputes.title")}
          {items.length > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{items.length}</span>}
        </Heading>
        <InfoHint>{t("marketWallet.disputes.help")}</InfoHint>
      </div>
      {error ? <p role="alert" className="text-sm text-rose-800">{moneyErrorText(error, t)}</p> : null}
      {items.map(item => <ServiceDisputeCard key={item.id} item={item} side={side} onSaved={saved} />)}
    </section> : null}
  </>;
}
