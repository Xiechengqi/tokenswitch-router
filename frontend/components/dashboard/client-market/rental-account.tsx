"use client";

import * as React from "react";
import Link from "next/link";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MarketGuideResponse } from "@/components/market/guide/compare";
import { RENTAL_ACCOUNTS, trialDuration, type RentalAccount } from "@/lib/client-checkout";
import { getClientRentalDetail } from "@/lib/client-rentals";
import { DASHBOARD_SHARE_MARKET_PATH, DASHBOARD_TOKEN_MARKET_PATH } from "@/lib/dashboard-nav";
import { onlineRequest, type OnlineLease, type OnlineListing } from "@/lib/online-client-market";

export type OpenMarkets = { token: boolean; share: boolean };

export function useOpenMarkets(enabled: boolean) {
  const [markets, setMarkets] = React.useState<OpenMarkets>({ token: false, share: false });
  React.useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    void fetch("/v1/market-guide", { cache: "no-store", signal: controller.signal })
      .then(response => response.ok ? response.json() : null)
      .then((guide: MarketGuideResponse | null) => {
        if (!controller.signal.aborted) setMarkets({ token: guide?.token?.open === true, share: guide?.share?.open === true });
      })
      .catch(() => {}); // No links until the site confirms which markets are open.
    return () => controller.abort();
  }, [enabled]);
  return markets;
}

const link = "rounded text-sky-800 underline underline-offset-2 hover:text-sky-950 focus-visible:outline-offset-[-2px]";

export function RentalMarketLinks({ markets }: { markets: OpenMarkets }) {
  const { t } = useLocaleText();
  return <>
    {markets.token && <Link className={link} href={DASHBOARD_TOKEN_MARKET_PATH}>{t("workspace.tokenMarket")}</Link>}
    {markets.share && <Link className={link} href={DASHBOARD_SHARE_MARKET_PATH}>{t("workspace.shareMarket")}</Link>}
  </>;
}

// Before approval there is no personal quote. The listing gives the ceiling,
// not the time left after a previous trial on this machine.
export function ApprovalTrial({ listing }: { listing: OnlineListing }) {
  const { locale, t } = useLocaleText();
  const { installationId, revision, trialHours, owned, cyclePriceMinor } = listing;
  const limit = !owned && cyclePriceMinor > 0 && Number.isSafeInteger(trialHours) && trialHours > 0 ? trialHours * 3600 : 0;
  const first = listing.rentalRecord?.everRented === false;
  const [remaining, setRemaining] = React.useState(0);
  React.useEffect(() => {
    if (!limit || first) return;
    const controller = new AbortController();
    const { signal } = controller;
    async function check() {
      const { leases } = await onlineRequest<{ leases: OnlineLease[] }>("leases", "GET", undefined, signal);
      // Newest first, capped at 200. A rent payment restores the next trial.
      const last = leases.find(row => row.installationId === installationId && row.activatedAt != null && row.cyclePriceMinor > 0);
      if (!last) return leases.length < 200 ? limit : 0;
      if (last.paidStarted) return limit;
      const { record } = await getClientRentalDetail("lease:" + last.leaseId, {}, signal);
      return record.offerRevision === revision ? record.trialSecondsRemaining ?? 0 : 0;
    }
    void check().then(seconds => {
      if (!signal.aborted) setRemaining(seconds);
    }).catch(() => {}); // Uncertain eligibility never blocks an application.
    return () => controller.abort();
  }, [installationId, revision, limit, first]);
  const seconds = first ? limit : remaining;
  if (!seconds || seconds > limit) return null;
  return <p className="text-sm text-slate-700">{t("clientMarket.shop.approvalTrial", { duration: trialDuration(seconds, locale) })}</p>;
}

export function RentalAccountQuestion({ value, onChange, required, disabled, markets, blocked, onFilter }: {
  value: RentalAccount | null;
  onChange: (account: RentalAccount) => void;
  required: boolean;
  disabled: boolean;
  markets: OpenMarkets;
  blocked?: "claude" | "openai";
  onFilter: () => void;
}) {
  const { t } = useLocaleText();
  const hint = React.useId();
  return (
    <fieldset className="grid min-w-0 gap-2" disabled={disabled} aria-describedby={hint}>
      <legend className="mb-2 text-sm font-semibold">{t("clientMarket.checkout.account")}</legend>
      <div className="grid min-w-0 gap-2 sm:grid-cols-2">
        {RENTAL_ACCOUNTS.map(account => (
          <label key={account} className="flex h-9 min-w-0 cursor-pointer items-center gap-2 rounded-lg border border-input px-2.5 text-sm hover:border-slate-400 has-[:checked]:bg-sky-100 has-[:checked]:font-semibold has-[:checked]:text-sky-800 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring">
            <input type="radio" name="client-rent-account" className="size-4 shrink-0 accent-slate-700"
              value={account} required={required} checked={value === account} onChange={() => onChange(account)} />
            {t(`clientMarket.checkout.account.${account}`)}
          </label>
        ))}
      </div>
      <div id={hint} aria-live="polite" className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs leading-5 text-slate-700">
        {value === "none" ? <>
          <span>{t("workspace.noAccount")}</span>
          <RentalMarketLinks markets={markets} />
        </> : value ? t("workspace.addAfterRent") : required ? t("clientMarket.checkout.pickAccount") : null}
      </div>
      {blocked && <Alert status="warning">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span>{t("clientMarket.checkout.blocked", { service: blocked === "claude" ? "Claude" : "ChatGPT" })}</span>
          <Button size="sm" variant="outline" className="h-9 focus-visible:outline-offset-[-2px]" isDisabled={disabled} onPress={onFilter}>
            {t("clientMarket.checkout.showReachable")}
          </Button>
        </div>
      </Alert>}
    </fieldset>
  );
}
