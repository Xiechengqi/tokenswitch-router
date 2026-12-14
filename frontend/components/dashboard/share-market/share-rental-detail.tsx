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
import { realizedValueText, useQuotaActor, useRentalValueUsage } from "@/components/dashboard/share-market/seat-value-quota";
import { getShareUserLimitStatus } from "@/lib/api";
import { formatQuotaPicos, formatUsdLimit, getMyValueQuotaStatus } from "@/lib/share-value-quota";
import { valueReadinessActor } from "@/lib/use-value-quota-readiness";
import type { ShareMarketSubscription } from "@/lib/types";
import { compactTokens } from "@/lib/utils";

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

/**
 * What the renter has used of the seat's own quota this period. Token seats
 * read the Share's usage rows; USD seats read only the renter's private row.
 */
function useRentalUsage(subscription: ShareMarketSubscription) {
  const { locale, t } = useLocaleText();
  const actor = useQuotaActor();
  const [usage, setUsage] = React.useState<{ subscriptionId: string; text: string } | null>(null);
  const { id, updatedAt, shareId, status, tokenLimit, tokenPeriod, renterEmail } = subscription;
  const valueLimit = subscription.valueQuota?.limitUsdMicros;
  const key = JSON.stringify([actor, id, updatedAt, valueLimit, tokenLimit, tokenPeriod, status, locale]);
  React.useEffect(() => {
    if (isTerminalSubscription(status) || (valueLimit == null && tokenLimit == null)) return;
    const controller = new AbortController();
    const period = t(`shareMarket.period.${tokenPeriod}`);
    const email = renterEmail?.trim().toLowerCase();
    const current = () => !controller.signal.aborted && actor === valueReadinessActor();
    if (valueLimit != null) {
      void getMyValueQuotaStatus(shareId, controller.signal)
        .then(({ items }) => {
          if (!current()) return;
          const row = items.find((item) => item.email === email && item.limitUsdMicros === valueLimit
            && item.tokenPeriod === tokenPeriod);
          const used = row ? formatQuotaPicos(row.usedPicos) : t("shareMarket.quota.syncing");
          setUsage({ subscriptionId: id, text: `${used} / ${formatUsdLimit(valueLimit)} · ${period}` });
        })
        .catch(() => undefined);
    } else if (tokenLimit != null) {
      void getShareUserLimitStatus(shareId)
        .then((page) => {
          const row = email ? page.rows?.find((item) => item.email.trim().toLowerCase() === email) : undefined;
          if (!current() || !row) return;
          setUsage({ subscriptionId: id, text: `${compactTokens(row.tokensUsed || 0, locale)} / ${compactTokens(tokenLimit, locale)} · ${period}` });
        })
        .catch(() => undefined);
    }
    return () => controller.abort();
  }, [shareId, status, tokenLimit, tokenPeriod, renterEmail, valueLimit, locale, t, actor, key]);
  // Same rental keeps its last figure while a newer snapshot is in flight.
  // A different rental never reuses it.
  if (isTerminalSubscription(status) || (valueLimit == null && tokenLimit == null)) return null;
  return usage?.subscriptionId === id && actor === valueReadinessActor() ? usage.text : null;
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
  const usage = useRentalUsage(subscription);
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
          t("shareMarket.parallelShort", { value: subscription.parallelLimit == null ? "∞" : subscription.parallelLimit }),
          formatSeatQuota(subscription, locale, t("common.unlimited"), (period) => t(`shareMarket.period.${period}`), (amount) => t("shareMarket.quota.usdAmount", { amount })),
        ].join(" · ") },
        ...(usage ? [{ label: t("shareMarket.quota.usedThisPeriod"), value: <span className="font-mono tabular-nums">{usage}</span> }] : []),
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
      <StatusDetails subscription={subscription} t={t} />
      {!isTerminalSubscription(subscription.status) && subscription.walletContract?.id && subscription.cyclePriceMinor != null && subscription.walletContract.afterTrial !== "end" ? (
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
