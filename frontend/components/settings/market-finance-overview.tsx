"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getMarketFinanceOverview, type MarketFinanceOverview } from "@/lib/market-wallet-api";
import { formatMinorUsd, formatWalletUnits } from "@/lib/market-wallet-money";
import type { MessageKey } from "@/lib/i18n";
import { financeDeskHref } from "@/lib/finance-navigation";
import { cn } from "@/lib/utils";

type Stat = { key: MessageKey; value: React.ReactNode; note?: string; alert?: boolean };
type Group = { key: MessageKey; total?: string; note?: string; stats: Stat[] };

export function CaseCounts({ open, critical, label }: { open: number; critical: number; label: string }) {
  const href = financeDeskHref("cases");
  const link = "underline underline-offset-2 focus-visible:outline-offset-[-2px]";
  return <>
    {open ? <a className={link} href={href}>{open}</a> : 0}
    <span className="ml-1 text-sm">{critical
      ? <a className={link} href={href + "&severity=critical"}>{label}</a>
      : label}</span>
  </>;
}

const positive = (raw: string) => { try { return BigInt(raw) > 0n; } catch { return false; } };

/** What the platform owes its users. Reservations are already part of the wallets; service fees are its own. */
export const totalPayableUnits = (o: Pick<MarketFinanceOverview, "walletPostedUnits" | "voucherOutstandingUnits" | "buyerRefundHeldUnits"
  | "unusedUnits" | "sellerPendingUnits" | "sellerFrozenUnits">) =>
  [o.walletPostedUnits, o.voucherOutstandingUnits, o.buyerRefundHeldUnits, o.unusedUnits, o.sellerPendingUnits, o.sellerFrozenUnits]
    .reduce((sum, raw) => sum + BigInt(raw), 0n).toString();

/** Downtime payments are a planned expense, not something to look into. */
export function unexplainedLoss({ ownerLossUnits, platformCoverUnits = "0" }: Pick<MarketFinanceOverview, "ownerLossUnits" | "platformCoverUnits">) {
  return ownerLossUnits !== platformCoverUnits && positive(ownerLossUnits);
}

export function MarketFinanceOverviewSection({ refreshKey }: { refreshKey: number }) {
  const { locale, t } = useLocaleText();
  const [overview, setOverview] = React.useState<MarketFinanceOverview | null>(null);
  const [error, setError] = React.useState("");

  React.useEffect(() => {
    let active = true;
    getMarketFinanceOverview()
      .then((value) => { if (active) { setOverview(value); setError(""); } })
      .catch((cause) => { if (active) setError(cause instanceof Error ? cause.message : String(cause)); });
    return () => { active = false; };
  }, [refreshKey]);

  if (!overview) {
    return error ? <p role="alert" className="text-sm text-destructive">{t("settings.marketFinance.overview.unavailable", { message: error })}</p> : null;
  }

  const units = (raw: string) => formatWalletUnits(raw, "$", locale);
  const groups: Group[] = [
    {
      key: "settings.marketFinance.overview.payable",
      total: units(totalPayableUnits(overview)),
      note: positive(overview.uncreditedCoverUnits)
        ? t("settings.marketFinance.overview.uncreditedCover", { amount: units(overview.uncreditedCoverUnits) }) : undefined,
      stats: [
        { key: "settings.marketFinance.overview.walletPosted", value: units(overview.walletPostedUnits),
          note: positive(overview.walletHeldUnits)
            ? t("settings.marketFinance.overview.walletHeld", { amount: units(overview.walletHeldUnits) }) : undefined },
        { key: "settings.marketFinance.overview.unused", value: units(overview.unusedUnits), alert: overview.unusedUnits.startsWith("-") },
        { key: "settings.marketFinance.overview.sellerPending", value: units(overview.sellerPendingUnits) },
        { key: "settings.marketFinance.overview.sellerFrozen", value: units(overview.sellerFrozenUnits) },
        { key: "settings.marketFinance.overview.voucherOutstanding", value: units(overview.voucherOutstandingUnits) },
        ...(positive(overview.buyerRefundHeldUnits)
          ? [{ key: "settings.marketFinance.overview.buyerRefundHeld" as const, value: units(overview.buyerRefundHeldUnits) }] : []),
      ],
    },
    {
      key: "settings.marketFinance.overview.income",
      stats: [
        { key: "marketFinanceOverview.gross", value: formatMinorUsd(overview.grossTopupMinor) },
        { key: "settings.marketFinance.overview.creditedTopups", value: formatMinorUsd(overview.creditedTopupMinor) },
        { key: "marketFinanceOverview.maintenance", value: units(overview.maintenanceRevenueUnits) },
        { key: "commission.pending", value: units(overview.commissionOutstandingUnits) },
        { key: "commission.revenue", value: units(overview.commissionRevenueUnits) },
        { key: "commission.reversed", value: units(overview.commissionReversedUnits) },
      ],
    },
    {
      key: "settings.marketFinance.overview.costs",
      stats: [
        { key: "settings.marketFinance.overview.ownerLoss", value: units(overview.ownerLossUnits), alert: unexplainedLoss(overview) },
        { key: "settings.marketFinance.overview.platformCover", value: units(overview.platformCoverUnits ?? "0") },
        { key: "settings.marketFinance.overview.gatewayCost", value: formatMinorUsd(overview.estimatedGatewayCostMinor) },
      ],
    },
    {
      key: "settings.marketFinance.overview.activity",
      stats: [
        { key: "settings.marketFinance.overview.sellerCredited", value: units(overview.sellerCreditedUnits) },
        { key: "settings.marketFinance.overview.openCases", alert: overview.openCriticalCases > 0,
          value: <CaseCounts open={overview.openCases} critical={overview.openCriticalCases}
            label={t("settings.receipts.critical", { n: overview.openCriticalCases })} /> },
        { key: "settings.marketFinance.overview.frozenLots", value: overview.frozenEarningLots.toLocaleString(locale) },
      ],
    },
  ];

  return (
    <div className="grid gap-5 rounded-xl border border-border bg-muted/30 p-5 text-foreground sm:p-7">
      {groups.map((group, index) => (
        <section key={group.key} aria-labelledby={`finance-group-${index}`} className={cn("min-w-0", index > 0 && "border-t border-slate-200 pt-5")}>
          <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
            <h4 id={`finance-group-${index}`} className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t(group.key)}</h4>
            {group.total ? <strong className="break-all text-lg tabular-nums tracking-tight sm:text-xl">{group.total}</strong> : null}
          </div>
          {group.note ? <p className="mt-1 text-xs text-muted-foreground">{group.note}</p> : null}
          <dl className="mt-3 grid grid-cols-2 gap-x-4 gap-y-5 lg:grid-cols-4">
            {group.stats.map((stat) => (
              <div key={stat.key} className="min-w-0 border-l border-border pl-3">
                <dt className="text-xs text-muted-foreground">{t(stat.key)}</dt>
                <dd className={cn("mt-1 break-words text-lg font-semibold tabular-nums tracking-tight sm:text-xl", stat.alert && "text-amber-700")}>
                  {stat.value}
                </dd>
                {stat.note ? <dd className="text-xs text-muted-foreground">{stat.note}</dd> : null}
              </div>
            ))}
          </dl>
        </section>
      ))}
    </div>
  );
}
