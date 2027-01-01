"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { ArrowUpRight } from "lucide-react";
import { upcomingStatus } from "@/lib/wallet-view";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useCachedResource } from "@/lib/cached-resource";
import { WALLET_UPCOMING_ID } from "@/lib/dashboard-nav";
import { subscribeMarketBalanceChanged } from "@/lib/market-balance-events";
import { getUpcomingCharges, type UpcomingCharges } from "@/lib/market-wallet-api";
import { formatUnitsCentsUp } from "@/lib/market-wallet-money";
import { ledgerHref, shortfallAfter } from "@/lib/wallet-ledger";
import { useHashScroll } from "@/lib/use-hash-scroll";

const VISIBLE = 5;

/** A null shortfall means no charges. Undefined means we don't know yet or the read failed. */
export function useUpcoming(enabled = true) {
  const { session } = useAuth();
  const actor = enabled && session?.authenticated ? session.user?.id || session.user?.email : undefined;
  const { data, error, refresh, updatedAt } = useCachedResource(actor ? `upcoming:${actor}` : null, getUpcomingCharges, { pollMs: 60_000 });
  React.useEffect(() => actor ? subscribeMarketBalanceChanged(actor, refresh) : undefined, [actor, refresh]);
  const plan = !error && data?.items?.length && /^\d+$/.test(data.shortfallUnits) ? data : null;
  const empty = !error && (data === null || data?.items?.length === 0);
  return { plan, updatedAt, shortfall: empty ? null : plan?.shortfallUnits };
}

function day(locale: string, ms: number) {
  return new Date(ms).toLocaleDateString(locale, { month: "short", day: "numeric" });
}

export function SpendWarning({ amount }: { amount: bigint }) {
  const { t, locale } = useLocaleText();
  const { plan } = useUpcoming();
  const gap = plan && shortfallAfter(plan.items, amount);
  if (!gap) return null;
  const { item, missing } = gap;
  return (
    <p role="status" className="break-words text-xs leading-5 text-amber-800">
      {t(item.kind === "share_renewal" ? "marketWallet.upcoming.warning" : "marketWallet.upcoming.warningRent", {
        date: day(locale, item.atMs), name: item.title || (item.kind === "client_renewal" ? "Client" : "Share"),
        amount: formatUnitsCentsUp(missing, "$", locale),
      })}
    </p>
  );
}

export function WalletUpcomingCharges({ plan, onTopup, redeemableVoucherUnits, onRedeem }: {
  plan: UpcomingCharges | null;
  onTopup: (shortfallUnits: string) => void;
  redeemableVoucherUnits?: string;
  onRedeem: () => void;
}) {
  const { t, locale } = useLocaleText();
  const [expanded, setExpanded] = React.useState(false);
  useHashScroll(WALLET_UPCOMING_ID, !!plan);
  if (!plan) return null;

  const { items, firstShortfallMs } = plan;
  const status = upcomingStatus(firstShortfallMs);
  const money = (units: string) => formatUnitsCentsUp(units, "$", locale);
  return (
    <section id={WALLET_UPCOMING_ID} aria-labelledby="upcoming-title" className="grid min-w-0 scroll-mt-20 gap-3 rounded-2xl border border-border bg-card p-5 shadow-md sm:p-6">
      <h3 id="upcoming-title" className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("marketWallet.upcoming.title")}</h3>
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 text-sm tabular-nums">
        <strong className="break-all text-lg font-semibold">{money(plan.totalUnits)}</strong>
        <span className={status.key === "marketWallet.upcoming.covered" ? "text-emerald-800" : "min-w-0 flex-auto text-amber-800"}>
          {t(status.key, firstShortfallMs == null ? undefined : { date: day(locale, firstShortfallMs), amount: money(plan.shortfallUnits) })}
        </span>
        {status.showTopup && <Button variant="primary" size="sm" className="h-9 shrink-0" onPress={() => onTopup(plan.shortfallUnits)}>{t("walletPage.topupLabel")}</Button>}
        {status.showTopup && redeemableVoucherUnits && /^[1-9]\d*$/.test(redeemableVoucherUnits) ? (
          <Button variant="outline" size="sm" className="h-9 max-w-full whitespace-normal border-slate-300" onPress={onRedeem}>
            {t("marketWallet.upcoming.redeem", { amount: money(redeemableVoucherUnits) })}
          </Button>
        ) : null}
      </div>
      <ol className="min-w-0 divide-y divide-slate-200 border-t border-slate-200">
        {(expanded ? items : items.slice(0, VISIBLE)).map((item, index) => {
          const short = BigInt(item.remainingUnits) < 0n;
          const kind = t(`walletPage.entry.${item.kind}`);
          return (
            <li key={`${item.kind}:${item.targetId ?? index}:${item.atMs}`}>
              <a href={ledgerHref(item) ?? undefined} className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-3 rounded-lg py-2.5 text-sm hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                <time className="whitespace-nowrap text-xs tabular-nums text-slate-600" dateTime={new Date(item.atMs).toISOString()}>{day(locale, item.atMs)}</time>
                <span className="grid min-w-0">
                  <span className="truncate font-medium" title={item.title ?? undefined}>{item.title || kind}</span>
                  {item.title && <span className="text-xs text-slate-600">{kind}</span>}
                </span>
                <span className="text-right">
                  <span className="flex items-center justify-end gap-1 tabular-nums">{money(item.amountUnits)}<ArrowUpRight aria-hidden className="size-3.5 text-slate-500" /></span>
                  {short && <span className="text-xs font-semibold text-amber-800">{t("marketWallet.upcoming.insufficient")}</span>}
                </span>
              </a>
            </li>
          );
        })}
      </ol>
      {items.length > VISIBLE && (
        <Button variant="ghost" size="sm" className="h-9 justify-self-center" aria-expanded={expanded} onPress={() => setExpanded(!expanded)}>
          {expanded ? t("marketWallet.upcoming.collapse") : t("marketWallet.upcoming.expand", { count: items.length })}
        </Button>
      )}
      {plan.recentTokenSpend && <p className="text-xs text-slate-600">{t("marketWallet.upcoming.tokenNote")}</p>}
    </section>
  );
}
