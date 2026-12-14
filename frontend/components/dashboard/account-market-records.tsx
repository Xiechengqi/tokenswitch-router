"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { SegmentedControl } from "@/components/common/segmented-control";
import { AccountClientSection } from "@/components/dashboard/account-client-section";
import { AccountShareSection } from "@/components/dashboard/account-share-section";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ACCOUNT_MARKET_FILTERS, accountMarketFilter, type AccountMarketFilter } from "@/lib/dashboard-nav";
import { replaceCurrentSearch } from "@/lib/url-search";

const SECTION_TITLES = { share: "account.listings.shareSection", client: "account.listings.clientSection" } as const;

export function AccountMarketRecords() {
  const { t } = useLocaleText();
  const searchParams = useSearchParams();
  const [market, setMarketState] = React.useState(() => accountMarketFilter(searchParams.get("market")));
  const focus = market === "all" ? null : searchParams.get("focus");

  const setMarket = (next: AccountMarketFilter) => {
    setMarketState(next);
    replaceCurrentSearch((params) => {
      if (next === "all") params.delete("market");
      else params.set("market", next);
      params.delete("focus");
    });
  };

  return (
    <div className="grid min-w-0 gap-6">
      <SegmentedControl
        value={market}
        onChange={setMarket}
        ariaLabel={t("account.market.filter")}
        size="sm"
        className="w-full max-w-sm"
        fullWidth
        items={ACCOUNT_MARKET_FILTERS.map((id) => ({ id, label: t(`account.market.filter.${id}`) }))}
      />
      {(["share", "client"] as const).filter((item) => market === "all" || market === item).map((item) => (
        <section key={item} aria-labelledby={`account-provider-${item}`} className="grid min-w-0 gap-3">
          <h3 id={`account-provider-${item}`} className="text-sm font-semibold text-foreground">{t(SECTION_TITLES[item])}</h3>
          {item === "share"
            ? <AccountShareSection focusId={market === "share" ? focus : null} />
            : <AccountClientSection focusKey={market === "client" ? focus : null} />}
        </section>
      ))}
    </div>
  );
}
