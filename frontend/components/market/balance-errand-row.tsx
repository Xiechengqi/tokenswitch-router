"use client";

import * as React from "react";
import Link from "next/link";
import { ArrowRight } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useMarketWalletBalance } from "@/components/market/market-wallet-balance-provider";
import { useUpcoming } from "@/components/wallet/upcoming-charges";
import {
  BALANCE_ERRAND_EVENT,
  clearBalanceErrand,
  errandMissingUnits,
  readBalanceErrand,
  type BalanceErrand,
} from "@/lib/balance-errand";
import { WALLET_UPCOMING_HREF } from "@/lib/dashboard-nav";
import { formatUnitsCentsUp } from "@/lib/market-wallet-money";
import { cn } from "@/lib/utils";

export type BalanceErrandState = {
  actor: string;
  errand: BalanceErrand | null;
  forUpcoming: boolean;
  /** Null until the balance is known. */
  missingUnits: string | null;
  covered: boolean;
  dismiss: () => void;
};

/** The app shell supplies the balance. Only a return to upcoming charges needs their live shortfall. */
export function useBalanceErrandState(availableOverride?: string, walletUpcoming?: ReturnType<typeof useUpcoming>): BalanceErrandState {
  const { session } = useAuth();
  const actor = session?.authenticated ? session.user?.id || "" : "";
  const { wallet } = useMarketWalletBalance();
  const [saved, setSaved] = React.useState<{ actor: string; errand: BalanceErrand | null }>();
  React.useEffect(() => {
    const read = () => setSaved({ actor, errand: readBalanceErrand(actor) });
    read();
    window.addEventListener(BALANCE_ERRAND_EVENT, read);
    window.addEventListener("storage", read);
    return () => {
      window.removeEventListener(BALANCE_ERRAND_EVENT, read);
      window.removeEventListener("storage", read);
    };
  }, [actor]);

  const errand = saved?.actor === actor ? saved.errand : null;
  const forUpcoming = errand?.kind === "balance" && errand.returnPath === WALLET_UPCOMING_HREF;
  const shopUpcoming = useUpcoming(forUpcoming && !walletUpcoming);
  const { shortfall, updatedAt } = walletUpcoming ?? shopUpcoming;
  // A cached empty schedule from before this click must not dismiss a new errand.
  const liveShortfall = forUpcoming && updatedAt >= errand.savedAt ? shortfall : undefined;
  const availableUnits = availableOverride ?? wallet?.availableUnits ?? null;
  const missingUnits = errand && availableUnits !== null
    ? errandMissingUnits(errand.requiredUnits, availableUnits, liveShortfall)
    : null;
  return {
    actor,
    errand,
    forUpcoming,
    missingUnits,
    covered: missingUnits === "0",
    dismiss: () => clearBalanceErrand(actor),
  };
}

/** One quiet white row: what the balance is for, and the way back. */
export function BalanceErrandRow({
  state,
  framed = true,
  className,
  extra,
}: {
  state: BalanceErrandState;
  /** Inside the wallet's existing status strip the row supplies no second card. */
  framed?: boolean;
  className?: string;
  /** A page-specific next step inside the same row. */
  extra?: React.ReactNode;
}) {
  const { t, locale } = useLocaleText();
  const errand = state.errand;
  if (!errand || state.missingUnits === null) return null;
  const balance = errand.kind === "balance";
  const label = errand.label ?? "";
  const missing = formatUnitsCentsUp(state.missingUnits, "$", locale);
  const action = (
    <Link
      href={errand.returnPath}
      // While money is still missing the buyer may only be having a look: keep it.
      onClick={state.covered ? state.dismiss : undefined}
      className={state.covered
        ? "inline-flex h-9 shrink-0 items-center gap-1 rounded-lg border border-slate-300 bg-white px-3 text-xs font-semibold text-slate-900 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        : "inline-flex h-9 shrink-0 items-center gap-1 text-sm font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"}
    >
      {balance ? t("balanceErrand.return") : state.covered ? t("balanceErrand.continue", { label }) : t("balanceErrand.back")}
      <ArrowRight className="size-3.5" aria-hidden />
    </Link>
  );
  const body = (
    <>
      <p className="min-w-0 flex-1 basis-64 text-sm leading-6 text-slate-700">
        {state.covered
          ? t(balance ? "balanceErrand.enough" : "balanceErrand.covered")
          : t(balance ? "balanceErrand.shortBalance" : "balanceErrand.short", { label, amount: missing })}
      </p>
      <span className="flex max-w-full flex-wrap items-center gap-x-3 gap-y-1">
        {extra}
        {action}
        <button
          type="button"
          className="inline-flex h-8 items-center rounded-md px-2 text-xs font-medium text-slate-500 hover:bg-slate-100 hover:text-slate-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onClick={state.dismiss}
        >
          {t("balanceErrand.dismiss")}
        </button>
      </span>
    </>
  );
  if (!framed) return <span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">{body}</span>;
  return (
    <div className={cn("flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border border-slate-300 bg-white px-3 py-2", className)}>
      {body}
    </div>
  );
}
