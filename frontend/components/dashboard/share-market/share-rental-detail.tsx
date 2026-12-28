"use client";
import { MaintenanceLine } from "@/components/market/maintenance";

import * as React from "react";
import Link from "next/link";
import { activeRental, connectHref } from "@/lib/share-onboarding";
import { isTerminalSubscription, needsRentalAttention, rentalShareLabel, rentalTermProgress, shareAfterTrialSwitch } from "./subscription-utils";
import { ShareConnectCredentials } from "../share-connect-dialog";
import { Button, Modal } from "@heroui/react";
import { ArrowUpRight, CalendarClock, CalendarX2, Gauge, Hourglass, Info, KeyRound, Settings2, Store, Tag, TriangleAlert } from "lucide-react";
import { DetailDisclosure, DetailRow, DetailRows } from "@/components/common/detail-rows";
import { RecordDetailList } from "@/components/common/expandable-record-table";
import { MarketServiceDisputeControl } from "@/components/dashboard/market-service-dispute-control";
import { MarketWalletRenewalCard } from "@/components/dashboard/market-wallet-renewal-card";
import { ShareControlProgressDetails } from "@/components/dashboard/share-market/control-progress-details";
import {
  formatSeatQuota,
  grantFailureMessageKey,
  integrityReasonText,
  integrityStatusKey,
  subscriptionStatusKey,
} from "@/components/dashboard/share-market/market-utils";
import {
  RentalActions,
  RentalApps,
  rentalPrice,
  rentalPriceParts,
  rentalServiceTerm,
} from "@/components/dashboard/share-market/rental-controls";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { trialHours, walletLifecycleKey } from "@/lib/client-checkout";
import { DASHBOARD_ACCOUNT_WALLET_PATH, shareMarketTenantHref } from "@/lib/dashboard-nav";
import { shareTrialSummary } from "@/lib/share-trial";
import { cn } from "@/lib/utils";
import { realizedValueText, useRentalValueUsage } from "@/components/dashboard/share-market/seat-value-quota";
import { RentalAddonHistory, RentalPlanRow, RentalQuotaHero, useRentalChange, useRentalQuota } from "./rental-quota";
import { durationText } from "./rental-quota-utils";
import { RentalStat, RentalStats, StatusChip, useMinuteClock, type RentalTone } from "./rental-ui";
import type { ShareMarketSubscription } from "@/lib/types";

type Translate = ReturnType<typeof useLocaleText>["t"];

const LINK_CLASS = "button button--outline button--sm h-9 whitespace-nowrap";

export function formatShortDate(value: string | null | undefined, locale: string) {
  if (!value) return "—";
  const timestamp = Date.parse(value);
  return Number.isFinite(timestamp)
    ? new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(new Date(timestamp))
    : value;
}

function formatDateTime(value: string | null | undefined, locale: string) {
  if (!value) return "—";
  const timestamp = Date.parse(value);
  return Number.isFinite(timestamp)
    ? new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(timestamp))
    : value;
}

/** One short line for "renews on / ends on / trial", shared by both markets. */
export function rentalTermText(
  rental: Pick<ShareMarketSubscription, "walletContract" | "expiresAt" | "serviceStartedAt">,
  locale: string,
  t: Translate,
) {
  const contract = rental.walletContract;
  if (contract) {
    return t(walletLifecycleKey(contract), {
      date: formatShortDate(contract.periodEnd, locale),
      hours: trialHours(contract.trialSecondsRemaining, locale),
    });
  }
  if (!rental.serviceStartedAt) return t("account.share.activationPending");
  return rental.expiresAt
    ? t("clientCheckout.lifecycle.expires", { date: formatShortDate(rental.expiresAt, locale) })
    : t("shareMarket.serviceDuration.permanent");
}

function rentalStatus(subscription: ShareMarketSubscription, t: Translate): { tone: RentalTone; text: string } {
  const { status } = subscription;
  if (activeRental(status)) {
    if (subscription.integrityState !== "compatible") return { tone: "danger", text: t(integrityStatusKey(subscription.integrityState)) };
    return subscription.trial?.phase === "trial"
      ? { tone: "info", text: t("rental.status.trial") }
      : { tone: "ok", text: t("rental.status.active") };
  }
  const key = subscriptionStatusKey(status);
  const text = key ? t(key) : status;
  if (status.endsWith("_failed")) return { tone: "danger", text };
  if (status === "billing_suspended" || status === "billing_suspend_pending") return { tone: "warn", text };
  return { tone: status === "released" ? "idle" : "info", text };
}

/** Which Share, and whether it is fine. Everything else belongs to the body. */
export function ShareRentalHeader({ subscription }: { subscription: ShareMarketSubscription }) {
  const { t } = useLocaleText();
  const { tone, text } = rentalStatus(subscription, t);
  return (
    <div className="flex min-w-0 items-center gap-3 pr-11">
      <span aria-hidden className="grid size-10 shrink-0 place-items-center rounded-xl border border-slate-300 bg-slate-50 text-slate-700">
        <Settings2 className="size-5" />
      </span>
      <div className="grid min-w-0 flex-1 gap-1">
        <Modal.Heading className="truncate text-base font-semibold leading-5" title={rentalShareLabel(subscription)}>{rentalShareLabel(subscription)}</Modal.Heading>
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-600">
          <StatusChip tone={tone}>{text}</StatusChip>
          {subscription.plan?.name ? <span className="min-w-0 truncate font-medium text-slate-700">{subscription.plan.name}</span> : null}
          <RentalApps subscription={subscription} size={14} />
        </div>
      </div>
    </div>
  );
}

/** Problems only. A healthy rental renders nothing here. */
function RentalNotice({ subscription }: { subscription: ShareMarketSubscription }) {
  const { t } = useLocaleText();
  const { status, walletContract, failureCode, integrityState } = subscription;
  const live = !isTerminalSubscription(status);
  const grantFailed = status === "grant_failed" || failureCode === "share_market_grant_contract_violation";
  const violated = integrityState !== "compatible";
  const failing = needsRentalAttention(subscription) && status !== "billing_suspended";
  const funds = live && walletContract && ["suspended", "review_required", "ending"].includes(walletContract.status)
    ? t(walletLifecycleKey(walletContract)) : "";
  const offline = activeRental(status) && subscription.shareOnline === false ? t("onboard.offline") : "";
  const attempts = failing && !subscription.controlProgress && subscription.grantAttempts != null;
  if (!funds && !offline && !grantFailed && !violated && !failureCode && !subscription.controlProgress && !subscription.releaseReason && !attempts) return null;
  const danger = grantFailed || violated || failing;
  // An ended rental states why it ended. That is history, not an alarm.
  const quiet = !live && !danger;
  return (
    <div className={cn(
      "flex min-w-0 items-start gap-2.5 rounded-xl border px-3 py-2.5 text-xs leading-5",
      danger ? "border-rose-200 bg-rose-50 text-rose-900" : quiet ? "border-slate-300 bg-slate-50 text-slate-700" : "border-amber-300 bg-amber-50 text-amber-900",
    )}>
      {quiet ? <Info aria-hidden className="mt-0.5 size-4 shrink-0" /> : <TriangleAlert aria-hidden className="mt-0.5 size-4 shrink-0" />}
      <div className="grid min-w-0 flex-1 gap-0.5">
        {funds ? <p className="font-medium">{funds}</p> : null}
        {offline ? <p>{offline}</p> : null}
        <ShareControlProgressDetails progress={subscription.controlProgress} />
        {grantFailed ? <p className="font-medium">{t(grantFailureMessageKey(failureCode))}</p> : null}
        {violated ? <p>{t(integrityStatusKey(integrityState))}{subscription.integrityReason ? ` · ${integrityReasonText(subscription.integrityReason, t)}` : ""}</p> : null}
        {attempts ? <p>{t("shareMarket.authorizationFailure.attempts", { count: subscription.grantAttempts! })}</p> : null}
        {subscription.releaseReason ? <p className="break-words">{t(status === "grant_failed" ? "shareMarket.authorizationFailure.reason" : "shareMarket.subscription.statusDetail", { reason: subscription.releaseReason })}</p> : null}
        {failureCode ? <p className="break-all font-mono text-[11px] opacity-80">{t("shareMarket.authorizationFailure.code", { code: failureCode })}</p> : null}
      </div>
      {walletContract?.status === "suspended" && live ? <Link href={DASHBOARD_ACCOUNT_WALLET_PATH} className={LINK_CLASS}>{t("rental.topup")}</Link> : null}
    </div>
  );
}

function KeyFacts({ subscription, renews }: { subscription: ShareMarketSubscription; renews: boolean }) {
  const { locale, t } = useLocaleText();
  const nowMs = useMinuteClock();
  const { walletContract } = subscription;
  const endsAt = walletContract?.periodEnd ?? subscription.expiresAt;
  const endMs = endsAt ? Date.parse(endsAt) : NaN;
  const { amount, unit } = rentalPriceParts(subscription, locale, t);
  const openEnded = !walletContract && rentalTermProgress(subscription, nowMs).permanent && !!subscription.serviceStartedAt;
  return (
    <RentalStats>
      {endMs > nowMs ? (
        <RentalStat icon={Hourglass} label={t(renews ? "rental.stat.renews" : "rental.stat.ends")}
          value={durationText(endMs - nowMs, locale)} hint={formatShortDate(endsAt, locale)} />
      ) : openEnded ? <RentalStat icon={Hourglass} label={t("rental.stat.term")} value={t("rental.stat.noExpiry")} /> : null}
      <RentalStat icon={Gauge} label={t("rental.stat.parallel")} value={String(subscription.effectiveParallelLimit ?? subscription.parallelLimit ?? "∞")} />
      <RentalStat icon={Tag} label={t("rental.stat.rent")} value={amount} unit={unit} />
    </RentalStats>
  );
}

export function ShareRentalDetail({
  subscription,
  busy,
  showHistory = false,
  onRelease,
  onTerminate,
  onViewTermination,
  onReportIssue,
  onAfterTrial,
  onChanged,
}: {
  subscription: ShareMarketSubscription;
  busy: boolean;
  showHistory?: boolean;
  onRelease?: () => void;
  onTerminate?: () => void;
  onViewTermination?: () => void;
  onReportIssue?: () => void;
  onAfterTrial?: () => void;
  onChanged: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  const [showKey, setShowKey] = React.useState("");
  const ended = isTerminalSubscription(subscription.status);
  const quota = useRentalQuota(subscription.shareId, subscription.id);
  const change = useRentalChange(quota, onChanged);
  const paid = subscription.cyclePriceMinor != null;
  const realized = realizedValueText(useRentalValueUsage(subscription.id, !ended && paid, subscription.updatedAt), locale, t);
  const connectable = activeRental(subscription.status) && !!subscription.subdomain;

  const neverResets = subscription.tokenPeriod === "lifetime" && !!(subscription.tokenLimit || subscription.valueQuota);
  const renewalOff = !ended && paid && (subscription.renewalBlocked || neverResets);
  const contractId = subscription.walletContract?.id;
  const canRenew = !ended && paid && !!contractId && !renewalOff && subscription.walletContract?.afterTrial !== "end";
  const afterTrial = ended ? null : shareAfterTrialSwitch(subscription);

  const trial = shareTrialSummary(subscription, locale, t);
  const started = subscription.serviceStartedAt
    ? `${t("shareMarket.serviceDuration.started")}: ${formatDateTime(subscription.serviceStartedAt, locale)}`
    : t("account.share.activationPending");
  const facts = (
    <RecordDetailList items={[
      { label: t("account.share.seat"), value: `#${subscription.seatPosition}` },
      { label: t("account.share.offer"), value: `${rentalPrice(subscription, locale, t)} · ${rentalServiceTerm(subscription, t)}` },
      { label: t("account.market.detail.limits"), value: [
        t("shareMarket.parallelShort", { value: subscription.effectiveParallelLimit ?? subscription.parallelLimit ?? "∞" }),
        formatSeatQuota(subscription, locale, t("common.unlimited"), (period) => t(`shareMarket.period.${period}`), (amount) => t("shareMarket.quota.usdAmount", { amount })),
      ].join(" · ") },
      { label: t("rental.term"), value: `${started} · ${rentalTermText(subscription, locale, t)}` },
      ...(subscription.releasedAt ? [{ label: t("account.market.detail.expires"), value: formatDateTime(subscription.releasedAt, locale) }] : []),
      ...(trial ? [{ label: t("account.market.detail.trial"), value: trial }] : []),
      ...(realized ? [{ label: t("shareMarket.realized.label"), value: realized }] : []),
      { label: t("account.share.updated"), value: formatDateTime(subscription.updatedAt, locale) },
    ]} />
  );

  return (
    <div className="grid min-w-0 gap-3">
      <MaintenanceLine plan={subscription.maintenance} />
      <RentalNotice subscription={subscription} />
      {ended ? facts : <>
        <RentalQuotaHero lease={subscription} quota={quota} change={change} />
        <KeyFacts subscription={subscription} renews={canRenew && subscription.walletContract?.renewalPolicy === "automatic"} />
      </>}
      {connectable ? (
        <section className="grid min-w-0 gap-3">
          <div className="grid grid-cols-2 gap-2">
            <Button className="h-11 w-full" variant="primary" aria-expanded={showKey === subscription.id}
              onPress={() => setShowKey(showKey === subscription.id ? "" : subscription.id)}><KeyRound aria-hidden className="size-4" />{t("dashboard.connect")}</Button>
            <a className="button button--outline h-11 w-full whitespace-nowrap" href={connectHref(subscription.shareId, subscription.id)}>{t("onboard.locate")}<ArrowUpRight aria-hidden className="size-4" /></a>
          </div>
          {showKey === subscription.id ? (
            <div className="min-w-0 rounded-xl border border-slate-300 bg-white p-3">
              <ShareConnectCredentials shareId={subscription.shareId} subdomain={subscription.subdomain!} apps={subscription.apps} />
            </div>
          ) : null}
        </section>
      ) : null}
      <DetailRows>
        {afterTrial ? (
          <DetailRow icon={CalendarClock} title={t("rental.afterTrial.title")}
            hint={afterTrial === "continue" ? t("rental.afterTrial.end") : t("rental.afterTrial.continue", { price: rentalPrice(subscription, locale, t) })}
            action={onAfterTrial ? (
              <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={onAfterTrial}>
                {t(afterTrial === "continue" ? "shareRent.afterTrial.continueShort" : "shareRent.afterTrial.endShort")}
              </Button>
            ) : null} />
        ) : null}
        {renewalOff ? (
          <DetailRow icon={CalendarX2} title={t("marketWallet.autoRenew")}
            hint={t(subscription.renewalBlocked ? "rental.renew.sellerStopped" : "rental.renew.lifetime")}
            action={<StatusChip tone="idle">{t("rental.renew.off")}</StatusChip>} />
        ) : null}
        {canRenew ? <MarketWalletRenewalCard contractId={contractId} refreshKey={subscription.updatedAt} onChanged={onChanged} /> : null}
        {ended ? null : <RentalPlanRow quota={quota} change={change} />}
        <DetailRow icon={Store} title={t("account.market.col.provider")}
          hint={<span className="inline-flex flex-wrap items-center gap-x-1.5"><span className="break-all">{subscription.ownerEmail}</span><ViolationBadge count={subscription.violations30d} /></span>} />
        <RentalAddonHistory orders={ended ? subscription.addonOrders : quota.q?.orders} />
        {ended ? null : <DetailDisclosure icon={Info} title={t("rental.more")}>{facts}</DetailDisclosure>}
        {/* A paid contract stays disputable after the rental ends: the backend
            accepts it until the seller's earnings are spent or refunded. */}
        <MarketServiceDisputeControl contractId={subscription.walletContractId} initiallyOpen={subscription.openWalletDispute} onChanged={onChanged} />
      </DetailRows>
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 empty:hidden">
        {showHistory ? <Link href={shareMarketTenantHref() + "&section=history"} className={LINK_CLASS}>
          {t("account.share.history")}<ArrowUpRight aria-hidden className="size-4" />
        </Link> : null}
        <div className="ml-auto min-w-0">
          <RentalActions subscription={subscription} t={t} busy={busy} renewalShown={canRenew} onRelease={onRelease} onTerminate={onTerminate} onViewTermination={onViewTermination} onReportIssue={onReportIssue} />
        </div>
      </div>
    </div>
  );
}
