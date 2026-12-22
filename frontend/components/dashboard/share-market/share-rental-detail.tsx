"use client";

import * as React from "react";
import Link from "next/link";
import { activeRental, connectHref } from "@/lib/share-onboarding";
import { isTerminalSubscription } from "./subscription-utils";
import { ShareConnectCredentials } from "../share-connect-dialog";
import { Button } from "@heroui/react";
import { ArrowUpRight } from "lucide-react";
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
  rentalPrice,
  rentalServiceTerm,
} from "@/components/dashboard/share-market/rental-controls";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { trialHours, walletLifecycleKey } from "@/lib/client-checkout";
import { shareMarketTenantHref } from "@/lib/dashboard-nav";
import { shareTrialSummary } from "@/lib/share-trial";
import { realizedValueText, useRentalValueUsage } from "@/components/dashboard/share-market/seat-value-quota";
import { RentalAddonHistory, RentalQuotaPanel } from "./rental-quota";
import type { ShareMarketSubscription } from "@/lib/types";

type Translate = ReturnType<typeof useLocaleText>["t"];

const LINK_CLASS = "inline-flex h-9 items-center gap-1.5 whitespace-nowrap rounded-md border border-border bg-background px-3 text-sm font-medium hover:bg-muted focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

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

function statusText(subscription: ShareMarketSubscription, t: Translate) {
  const key = subscriptionStatusKey(subscription.status);
  return key ? t(key) : subscription.status;
}

function StatusDetails({ subscription, t }: { subscription: ShareMarketSubscription; t: Translate }) {
  const grantFailed = subscription.status === "grant_failed";
  const grantContractViolation = subscription.failureCode === "share_market_grant_contract_violation";
  const hasStatusDetail = grantFailed
    || !!subscription.controlProgress
    || !!subscription.releaseReason
    || !!subscription.failureCode
    || subscription.grantAttempts != null
    || subscription.integrityState !== "compatible";
  if (!hasStatusDetail) return null;
  return (
    <div className="grid gap-0.5 border-l-2 border-rose-400 bg-rose-50 px-3 py-2 text-xs leading-5 text-rose-900">
      <ShareControlProgressDetails progress={subscription.controlProgress} />
      {grantFailed || grantContractViolation ? <p className="font-medium">{t(grantFailureMessageKey(subscription.failureCode))}</p> : null}
      {subscription.failureCode ? <p className="break-all font-mono text-[11px] text-rose-800">{t("shareMarket.authorizationFailure.code", { code: subscription.failureCode })}</p> : null}
      {!subscription.controlProgress && subscription.grantAttempts != null ? <p>{t("shareMarket.authorizationFailure.attempts", { count: subscription.grantAttempts })}</p> : null}
      {subscription.releaseReason ? <p className="break-words text-rose-800/80">{t(grantFailed ? "shareMarket.authorizationFailure.reason" : "shareMarket.subscription.statusDetail", { reason: subscription.releaseReason })}</p> : null}
      {subscription.integrityState !== "compatible" ? <p>{t(integrityStatusKey(subscription.integrityState))}{subscription.integrityReason ? ` · ${integrityReasonText(subscription.integrityReason, t)}` : ""}</p> : null}
    </div>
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
  const trial = shareTrialSummary(subscription, locale, t);

  const [showKey, setShowKey] = React.useState("");
  const realized = realizedValueText(
    useRentalValueUsage(subscription.id, !isTerminalSubscription(subscription.status) && subscription.cyclePriceMinor != null, subscription.updatedAt),
    locale,
    t,
  );
  const started = subscription.serviceStartedAt
    ? `${t("shareMarket.serviceDuration.started")}: ${formatDateTime(subscription.serviceStartedAt, locale)}`
    : t("account.share.activationPending");
  return (
    <div className="grid min-w-0 gap-3">
      {activeRental(subscription.status) && subscription.subdomain && (
        <section className="grid min-w-0 gap-3 rounded-lg border border-slate-300 bg-white p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button className="h-9" size="sm" variant="primary" aria-expanded={showKey === subscription.id}
              onPress={() => setShowKey(showKey === subscription.id ? "" : subscription.id)}>{t("dashboard.connect")}</Button>
            <a className={LINK_CLASS} href={connectHref(subscription.shareId, subscription.id)}>{t("onboard.locate")}<ArrowUpRight className="size-4" /></a>
          </div>
          {subscription.shareOnline === false && <p className="text-xs text-amber-800">{t("onboard.offline")}</p>}
          {showKey === subscription.id && <ShareConnectCredentials shareId={subscription.shareId} subdomain={subscription.subdomain} apps={subscription.apps} />}
        </section>
      )}
      <RecordDetailList items={[
        { label: t("account.market.col.status"), value: statusText(subscription, t) },
        { label: t("account.share.seat"), value: `#${subscription.seatPosition}` },
        { label: t("account.share.offer"), value: `${rentalPrice(subscription, locale, t)} · ${rentalServiceTerm(subscription, t)}` },
        { label: t("account.market.detail.limits"), value: [
          t("shareMarket.parallelShort", { value: subscription.effectiveParallelLimit ?? subscription.parallelLimit ?? "∞" }),
          formatSeatQuota(subscription, locale, t("common.unlimited"), (period) => t(`shareMarket.period.${period}`), (amount) => t("shareMarket.quota.usdAmount", { amount })),
        ].join(" · ") },
        ...(realized ? [{ label: t("shareMarket.realized.label"), value: realized }] : []),
        { label: t("account.market.detail.service"), value: `${started} · ${rentalTermText(subscription, locale, t)}` },
        ...(subscription.releasedAt ? [{ label: t("account.market.detail.expires"), value: formatDateTime(subscription.releasedAt, locale) }] : []),
        ...(trial ? [{ label: t("account.market.detail.trial"), value: trial }] : []),
        {
          label: t("account.market.col.provider"),
          value: (
            <span className="inline-flex flex-wrap items-center gap-x-1.5">
              <span className="break-all">{subscription.ownerEmail}</span>
              <ViolationBadge count={subscription.violations30d} />
            </span>
          ),
        },
        { label: t("account.share.updated"), value: formatDateTime(subscription.updatedAt, locale) },
      ]} />
      {isTerminalSubscription(subscription.status)
        ? <RentalAddonHistory orders={subscription.addonOrders} />
        : <RentalQuotaPanel shareId={subscription.shareId} lease={subscription} detail onChanged={onChanged} />}
      <StatusDetails subscription={subscription} t={t} />
      {!isTerminalSubscription(subscription.status) && subscription.cyclePriceMinor != null &&
        (subscription.renewalBlocked || (subscription.tokenPeriod === "lifetime" && (subscription.tokenLimit || subscription.valueQuota))) && (
        <p className="text-xs text-amber-800">{subscription.renewalBlocked
          ? (locale.startsWith("zh") ? "卖家已停止续租，本期结束后到期。" : "The seller has stopped renewals. Access ends this period.")
          : (locale.startsWith("zh") ? "额度不重置，到期后不再自动扣款。" : "This quota never resets. No automatic renewal charge.")}</p>
      )}
      {!isTerminalSubscription(subscription.status) && subscription.walletContract?.id && subscription.cyclePriceMinor != null && subscription.walletContract.afterTrial !== "end" && !subscription.renewalBlocked && !(subscription.tokenPeriod==="lifetime" && (subscription.tokenLimit || subscription.valueQuota)) ? (
        <MarketWalletRenewalCard contractId={subscription.walletContract.id} refreshKey={subscription.updatedAt} compact onChanged={onChanged} />
      ) : null}
      {/* A paid contract stays disputable after the rental ends: the backend
          accepts it until the seller's earnings are spent or refunded. */}
      <MarketServiceDisputeControl contractId={subscription.walletContractId} initiallyOpen={subscription.openWalletDispute} onChanged={onChanged} />
      <div className="flex flex-wrap items-center justify-end gap-2">
        <RentalActions subscription={subscription} t={t} busy={busy} onRelease={onRelease} onTerminate={onTerminate} onViewTermination={onViewTermination} onReportIssue={onReportIssue} onAfterTrial={isTerminalSubscription(subscription.status) ? undefined : onAfterTrial} />
        {showHistory && <Link href={shareMarketTenantHref() + "&section=history"} className={LINK_CLASS}>
          {t("account.share.history")}<ArrowUpRight className="size-4" />
        </Link>}
      </div>
    </div>
  );
}
