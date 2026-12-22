"use client";
import { walletLifecycleKey, trialHours } from "@/lib/client-checkout";
import { shareTrialSummary } from "@/lib/share-trial";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { readAuthState } from "@/lib/auth";
import { sameLoginContext } from "@/lib/password-auth";
import { useQuotaActor } from "./seat-value-quota";
import { Button } from "@heroui/react";
import { Loader2, RotateCcw } from "lucide-react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ShareTerminationDialog, type ShareTerminationSelection } from "@/components/market/share-termination-dialog";
import { ShareAfterTrialDialog, type ShareAfterTrialTarget } from "@/components/dashboard/share-market/after-trial-dialog";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { rentalReleaseMode, rentalTermProgress, shareAfterTrialSwitch } from "@/components/dashboard/share-market/subscription-utils";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { releaseShareMarketSubscription } from "@/lib/api";
import { formatUsdMoney } from "@/lib/market-money";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import type { ShareMarketSubscription } from "@/lib/types";
import { cn } from "@/lib/utils";
import { shareTerminationBlockedMessage } from "@/lib/share-termination";
import {
  isCoreShareApp,
  shareMarketMutationError,
} from "@/components/dashboard/share-market/market-utils";

type Translate = ReturnType<typeof useLocaleText>["t"];

function formatUtcDateTime(value: string | null | undefined, locale: string) {
  if (!value) return "-";
  const timestamp = Date.parse(value);
  if (!Number.isFinite(timestamp)) return value;
  return `${new Intl.DateTimeFormat(locale, {
    dateStyle: "medium",
    timeStyle: "short",
    timeZone: "UTC",
  }).format(new Date(timestamp))} UTC`;
}

function rentalApps(subscription: ShareMarketSubscription) {
  return [...new Set(
    (subscription.apps?.length ? subscription.apps : [subscription.appType]).filter(isCoreShareApp),
  )];
}

export function rentalPriceParts(subscription: ShareMarketSubscription, locale: string, t: Translate): { amount: string; unit?: string } {
  if (
    subscription.pricingModel === "prepaid_calendar_month"
    && subscription.cyclePriceMinor != null
  ) {
    return { amount: formatUsdMoney(subscription.cyclePriceMinor, locale), unit: t("market.month") };
  }
  if (
    subscription.pricingModel === "free"
    || subscription.dailyRateMinor == null
  ) {
    return { amount: t("shareMarket.free") };
  }
  return { amount: formatUsdMoney(subscription.dailyRateMinor, locale), unit: t("market.day") };
}

export function rentalPrice(subscription: ShareMarketSubscription, locale: string, t: Translate) {
  const { amount, unit } = rentalPriceParts(subscription, locale, t);
  return unit ? `${amount} / ${unit}` : amount;
}

/** The term frozen into the rental at rent time, independent of what the listing says today. */
export function rentalServiceTerm(subscription: ShareMarketSubscription, t: Translate) {
  if (subscription.pricingModel === "prepaid_calendar_month") {
    return t("shareMarket.serviceDuration.monthlyManaged");
  }
  return subscription.serviceDurationDays == null
    ? t("shareMarket.serviceDuration.permanent")
    : t("shareMarket.serviceDuration.daysValue", { count: subscription.serviceDurationDays });
}

/**
 * What the rider pays and how long the seat still runs, on the card itself.
 * The rate is the one frozen into their rental — the listing price next to it can already
 * have moved — and the countdown replaces an expiry timestamp nobody converts correctly.
 * It ticks once a minute, which is as fast as a day/hour readout can ever change.
 */
export function RentalTermLine({
  subscription,
  className,
}: {
  subscription: ShareMarketSubscription;
  className?: string;
}) {
  const { locale, t } = useLocaleText();
  const [nowMs, setNowMs] = React.useState(() => Date.now());

  React.useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const contract = subscription.walletContract;
  const progress = rentalTermProgress(subscription, nowMs);
  const remaining = contract
    ? t(contract.afterTrial === "end" && contract.status === "trialing" ? "shareRent.lifecycle.trialOnly" : walletLifecycleKey(contract), { date: formatUtcDateTime(contract.periodEnd, locale), hours: trialHours(contract.trialSecondsRemaining, locale) })
    : progress.pending
      ? t("account.share.activationPending")
      : progress.expired
        ? t("shareMarket.serviceDuration.expired")
        : progress.days != null
          ? t("shareMarket.serviceDuration.remainingDays", { count: progress.days })
          : progress.hours != null
            ? t("shareMarket.serviceDuration.remainingHours", { count: progress.hours })
            : t("shareMarket.serviceDuration.permanent");
  const urgent = contract
    ? ["suspended", "ending", "review_required"].includes(contract.status)
    : progress.expired || progress.hours != null || (progress.days ?? 99) <= 2;

  return (
    <p className={cn("flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5 text-[10px] leading-4 text-slate-500", className)}>
      <strong className="font-semibold tabular-nums text-slate-700">{rentalPrice(subscription, locale, t)}</strong>
      <span>{rentalServiceTerm(subscription, t)}</span>
      <span className={cn("tabular-nums", urgent ? "font-medium text-amber-700" : null)}>{remaining}</span>
      {shareTrialSummary(subscription, locale, t) ? <span>{shareTrialSummary(subscription, locale, t)}</span> : null}
    </p>
  );
}


export function RentalApps({ subscription, size = 16 }: { subscription: ShareMarketSubscription; size?: number }) {
  const apps = rentalApps(subscription);
  if (!apps.length) return null;
  return (
    <span className="inline-flex shrink-0 items-center gap-1" title={apps.map((app) => SHARE_APP_LABELS[app]).join(" / ")}>
      {apps.map((app) => <ShareAppLogo key={app} app={app} size={size} />)}
    </span>
  );
}

/** The exits: return, end early, report a problem, open the settlement. */
export function RentalActions({
  subscription,
  t,
  busy,
  renewalShown = false,
  onRelease,
  onTerminate,
  onViewTermination,
  onReportIssue,
}: {
  subscription: ShareMarketSubscription;
  t: Translate;
  busy?: boolean;
  /** A renewal switch is on screen. "Do not renew" is that same switch turned off. */
  renewalShown?: boolean;
  onRelease?: () => void;
  onTerminate?: () => void;
  onViewTermination?: () => void;
  /** The seat forbids early termination; only a service problem can end it. */
  onReportIssue?: () => void;
}) {
  const mode = rentalReleaseMode(subscription);
  const releaseMode = renewalShown && mode === "period_end" ? null : mode;
  const blockedMessage = !subscription.canTerminateImmediately && !subscription.terminationId
    && subscription.status !== "revoke_pending" && subscription.status !== "revoke_failed"
    ? shareTerminationBlockedMessage(subscription.terminationBlockedReason)
    : null;
  return (
    <div className="flex min-w-0 flex-wrap items-center justify-end gap-2 empty:hidden">
      {blockedMessage ? <p className="min-w-0 flex-1 basis-48 text-xs leading-4 text-slate-600">{t(blockedMessage)}</p> : null}
      {releaseMode && onRelease ? (
        <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onClick={onRelease}>
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RotateCcw className="h-3.5 w-3.5" />}
          {t(releaseMode === "period_end" ? "shareTermination.renewalOff" : "shareMarket.release")}
        </Button>
      ) : null}
      {!subscription.canTerminateImmediately && subscription.canReportServiceIssue && !subscription.terminationId && onReportIssue
        ? <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={onReportIssue}>{t("shareRent.reportIssue")}</Button>
        : null}
      {subscription.terminationId && onViewTermination ? <Button size="sm" variant="outline" className="h-9" onPress={onViewTermination}>{t("shareTermination.view")}</Button> : null}
      {subscription.canTerminateImmediately && onTerminate ? <Button size="sm" variant="danger-soft" className="h-9" isDisabled={busy} onPress={onTerminate}>{t("shareTermination.immediate")}</Button> : null}
    </div>
  );
}


type PendingAction = {
  subscriptionId: string;
  title: string;
  description: string;
  label: string;
  run: () => Promise<unknown>;
};

export function useShareMarketRentalActions(onChanged: () => Promise<void> | void) {
  const { locale, t } = useLocaleText();
  const { session } = useAuth();
  const [busyId, setBusyId] = React.useState("");
  const [action, setAction] = React.useState<PendingAction | null>(null);
  const [error, setError] = React.useState("");
  const [termination, setTermination] = React.useState<ShareTerminationSelection | null>(null);
  const [afterTrial, setAfterTrial] = React.useState<ShareAfterTrialTarget | null>(null);
  const actor = useQuotaActor();
  const generation = React.useRef(0);
  const flight = React.useRef(false);
  React.useEffect(() => {
    ++generation.current; flight.current = false;
    setTermination(null); setAfterTrial(null); setAction(null); setBusyId(""); setError("");
    return () => { ++generation.current; };
  }, [actor, session?.user?.id]);

  const run = async (subscriptionId: string, operation: () => Promise<unknown>) => {
    if (flight.current) return;
    const epoch = generation.current;
    const auth = readAuthState();
    const current = () => epoch === generation.current && sameLoginContext(auth, readAuthState());
    flight.current = true;
    setBusyId(subscriptionId);
    setError("");
    try {
      await operation();
      if (!current()) return;
      if (session?.user?.id) notifyMarketBalanceChanged(session.user.id);
      setAction(null);
      await onChanged();
    } catch (reason) {
      if (current()) setError(shareMarketMutationError(reason, t));
    } finally {
      if (current()) { flight.current = false; setBusyId(""); }
    }
  };

  const rowActions = (subscription: ShareMarketSubscription) => ({
    onTerminate: subscription.canTerminateImmediately ? () => setTermination({ subscriptionId: subscription.id }) : undefined,
    onViewTermination: subscription.terminationId ? () => setTermination({ id: subscription.terminationId! }) : undefined,
    onReportIssue: !subscription.canTerminateImmediately && subscription.canReportServiceIssue && !subscription.terminationId
      ? () => setTermination({ subscriptionId: subscription.id })
      : undefined,
    onAfterTrial: shareAfterTrialSwitch(subscription)
      ? () => setAfterTrial({ subscription, to: shareAfterTrialSwitch(subscription)!, price: rentalPrice(subscription, locale, t) })
      : undefined,
    onRelease: rentalReleaseMode(subscription)
      ? () => setAction({
        subscriptionId: subscription.id,
        title: t(rentalReleaseMode(subscription) === "period_end"
          ? "shareMarket.confirm.releaseMonthlyTitle"
          : subscription.pricingModel === "prepaid_calendar_month" ? "shareMarket.confirm.releaseImmediateTitle" : "shareMarket.confirm.releaseTitle"),
        description: rentalReleaseMode(subscription) === "period_end"
          ? t("shareMarket.confirm.releaseMonthlyDescription", { share: subscription.shareName, time: formatUtcDateTime(subscription.walletContract?.periodEnd, locale) })
          : t(subscription.pricingModel === "prepaid_calendar_month" ? "shareMarket.confirm.releaseImmediateDescription" : "shareMarket.confirm.releaseDescription", { share: subscription.shareName }),
        label: t("shareMarket.release"),
        run: () => releaseShareMarketSubscription(subscription.id),
      })
      : undefined,

  });

  const dialog = (<>
    <ConfirmAlertDialog
      open={!!action}
      title={action?.title || ""}
      description={action?.description || ""}
      confirmLabel={action?.label || ""}
      cancelLabel={t("common.cancel")}
      tone="warning"
      busy={!!busyId}
      onConfirm={() => action && void run(action.subscriptionId, action.run)}
      onOpenChange={(open) => !open && !busyId && setAction(null)}
    />
    <ShareTerminationDialog selection={termination} onClose={() => setTermination(null)} onChanged={() => { void onChanged(); }} />
    <ShareAfterTrialDialog target={afterTrial} onClose={() => setAfterTrial(null)} onChanged={onChanged} />
    </>
  );

  return {
    busyId,
    error,
    setError,
    rowActions,
    dialog,
    interactionActive: !!busyId || !!action || !!termination || !!afterTrial,
  };
}
