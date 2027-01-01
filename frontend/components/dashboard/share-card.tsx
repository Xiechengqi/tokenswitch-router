"use client";
import { VerificationBadge } from "@/components/common/market-verification";
import { useBuddyCreditClock } from "@/lib/use-buddy-credit-clock";
import { ShareAvailabilityMetric } from "@/components/dashboard/share-availability-metric";
import { canConnectShare } from "@/lib/share-onboarding";
import { shareAccountPresentation } from "./share-account-presentation";

import {ShareCapabilitySummary} from "./share-capability-summary";


import { ClientShareMarketEntryButton } from "./client-share-market";

import { Card } from "@heroui/react";
import { Eye, Link2, Pencil, Star } from "lucide-react";
import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  operationalReasonLabel,
  operationalStateLabel,
  routeCheckLabel,
  routeFailureCount,
  routeFailureLabel,
  shareOperationalSummary,
} from "@/components/dashboard/operational-status";
import { useDashboardFocus } from "@/components/dashboard/dashboard-focus";
import {
  averageRecentLatencyMs,
  formatDurationShort,
  formatLatencySeconds,
  formatTps,
  formatTtftTps,
  isUnlimitedExpiry,
  latencyResponseToneClass,
  parallelOccupancyTitle,
  modelHealthTitle,
  modelHealthTone,
  providerActualModelNames,
  recentSharePerformance,
  shareOutputThroughput,
  resolveShareAppRuntime,
  shareDisplayTitle,
  shareEditPendingLabel,
  shareExpiryProgress,
  expiryTitle,
  type CoreShareApp,
} from "@/components/dashboard/share-dashboard-utils";
import type { ShareRequestLog, ShareView } from "@/lib/types";
import {
  cn,
  compactTokens,
  formatDateTime,
  preferredScrollBehavior,
} from "@/lib/utils";
import {
  ShareProviderLogo,
  shareProviderLogoEntries,
} from "@/components/dashboard/share-provider-logo";
import {
  primaryShareAccountApp,
  shareEnabledApps,
  SHARE_APP_LABELS,
} from "@/lib/share-app";
import { ShareCardLinkButton } from "./share-card-link-button";
import { ShareOfferRow } from "./share-offer-row";
import type { GuideShareOffer } from "@/components/market/guide/compare";
import { ShareGatewayCooldown } from "./share-gateway-cooldown";
import { ShareAccountForecast, ShareProviderStatusPanel } from "@/components/dashboard/share-provider-status-panel";
import { SubscriptionUsageMeters } from "@/components/dashboard/subscription-usage-meters";
import { ShareMetricDialog, ShareMetricRow } from "@/components/dashboard/share-metric-dialog";
import { visibleUsage } from "@/lib/subscription-usage";
import { useShareFavorites } from "@/components/dashboard/use-share-favorites";

function requestBelongsToApp(request: ShareRequestLog, app: CoreShareApp) {
  const appType = (request.appType || "").trim().toLowerCase();
  if (appType) return appType === app;
  return (request.requestAgent || "").trim().toLowerCase() === app;
}

function isUnlimited(value?: number) {
  return Number(value) < 0;
}

function shouldOpenShareCard(
  event: React.MouseEvent<HTMLElement>,
  pointerDown: { x: number; y: number } | null,
) {
  if (pointerDown) {
    const deltaX = Math.abs(event.clientX - pointerDown.x);
    const deltaY = Math.abs(event.clientY - pointerDown.y);
    if (deltaX > 4 || deltaY > 4) return false;
  }

  const selection = window.getSelection();
  if (selection && !selection.isCollapsed && selection.toString().trim()) {
    return false;
  }

  const target = event.target as HTMLElement | null;
  if (target?.closest("button,a,[data-no-row-drawer]")) {
    return false;
  }

  return true;
}

export const ShareCard = React.memo(function ShareCard({
  share,
  offer,
  onOpen,
  rentalFooter,
  standalone = false,
  highlighted = false,
  onEdit,
  onConnect,
}: {
  share: ShareView;
  offer?: GuideShareOffer;
  rentalFooter?: React.ReactNode;
  standalone?: boolean;
  highlighted?: boolean;
  onOpen: (share: ShareView) => void;
  onEdit: (share: ShareView, focusLimits?: boolean) => void;
  onConnect: (share: ShareView) => void;
}) {
  const { locale, t } = useLocaleText();
  const focus = useDashboardFocus();
  const cardRef = React.useRef<HTMLDivElement | null>(null);
  const pointerDownRef = React.useRef<{ x: number; y: number } | null>(null);
  const apps = shareEnabledApps(share);
  const app = primaryShareAccountApp(apps, share.appType);
  const appRequests =
    apps.length === 1 && app
      ? (share.recentRequests || []).filter((request) =>
          requestBelongsToApp(request, app),
        )
      : share.recentRequests || [];
  const tokensUsed = share.tokensUsed || 0;
  const tokenLimit = share.tokenLimit;
  const parallelLimit = share.parallelLimit;
  const activeRequests =
    apps.length === 1 && app
      ? (share.activeRequestsByApp?.[app] ?? 0)
      : share.activeRequests || 0;
  const averageLatency = averageRecentLatencyMs(appRequests);
  const performance = recentSharePerformance(appRequests);
  const runtime = app ? resolveShareAppRuntime(share, app) : undefined;
  useBuddyCreditClock([runtime?.quota]);
  const providerLogos = shareProviderLogoEntries(share);
  const modelPolicyEntries = apps.flatMap((entryApp) => {
    const entryRuntime = resolveShareAppRuntime(share, entryApp);
    if (!entryRuntime) return [];
    const text = providerActualModelNames(
      entryRuntime,
      t("dashboard.modelPolicyPassthrough"),
      t,
    );
    return [{ app: entryApp, runtime: entryRuntime, text }];
  });
  const modelPolicySummary = modelPolicyEntries
    .map((entry) => `${SHARE_APP_LABELS[entry.app]}: ${entry.text}`)
    .join(" · ");
  const providerEnabled = app ? !!share.support?.[app] : !!runtime;
  const actualModels =
    modelPolicySummary ||
    (providerEnabled && runtime
      ? providerActualModelNames(
          runtime,
          t("dashboard.modelPolicyPassthrough"),
          t,
        )
      : "-");
  const healthTone = modelHealthTone(share, undefined, locale);
  const providerPanelView = {
    ...shareAccountPresentation(providerEnabled ? runtime : undefined, locale, {
      allowIdentityFallback: share.canViewAccountIdentity ?? share.canManage === true,
    }),
    modelsLine: actualModels,
    modelsTitle: actualModels,
    panelTitle: modelHealthTitle(share, undefined, locale),
    toneClassName: healthTone.className,
    healthLabel: "detailLabel" in healthTone
      ? healthTone.detailLabel || (healthTone.state === "healthy" ? healthTone.label : undefined)
      : undefined,
  };
  const summary = shareOperationalSummary(share);
  const issue = summary.primaryReason
    ? operationalReasonLabel(summary.primaryReason, t)
    : null;
  const title = shareDisplayTitle(share);
  const description = share.description?.trim() || "";
  const usageText = compactTokens(tokensUsed) + (isUnlimited(tokenLimit) ? "" : ` / ${compactTokens(tokenLimit)}`);
  const usagePercent =
    !isUnlimited(tokenLimit) && Number(tokenLimit) > 0
      ? Math.min(100, Math.max(0, (tokensUsed / Number(tokenLimit)) * 100))
      : null;
  // Unlimited dimensions show only the current value: "/ ∞" reads as a quota.
  const neverExpires = isUnlimitedExpiry(share.expiresAt);
  const expiryLabel = neverExpires
    ? formatDurationShort(share.createdAt, locale, "elapsed")
    : shareExpiryProgress(share, locale);
  const expiryHint = `${formatDateTime(share.createdAt)} / ${neverExpires ? t("dashboard.permanent") : expiryTitle(share.expiresAt)}`;
  const parallelTitle = parallelOccupancyTitle(
    share,
    apps.length === 1 ? app : null,
    t,
  );
  const editPending = share.canManage && share.activeEdit?.status === "pending";
  const editRejected =
    share.canManage && share.activeEdit?.status === "rejected";
  const focused = standalone ? highlighted : focus.isFocused("share", share.shareId);
  const related = focus.isRelated("share", share.shareId);
  const dimmed = !standalone && Boolean(focus.target) && !related;
  const unavailable = "state" in healthTone && healthTone.state === "unavailable";
  const routeCheck = share.routeHealth;
  const routeFailure = summary.primaryReason?.code === "health_check_failed" ? summary.primaryReason : undefined;
  const showRouteCheck = routeCheck && (routeFailure || summary.state === "online");
  const dotTitle = unavailable ? t("availability.now") : showRouteCheck
    ? [
        routeFailure && routeCheck.status === "unknown"
          ? routeFailureLabel(routeFailure, routeCheck, t) : null,
        routeCheckLabel(routeCheck, t),
        routeFailureCount(routeCheck, t),
        formatDateTime(routeCheck.checkedAt * 1000, locale),
      ].filter(Boolean).join(" · ")
    : issue || operationalStateLabel(summary.state, t);
  const stateTone =
    unavailable || summary.state === "offline"
      ? "border-rose-200"
      : summary.state === "reconnecting"
        ? "border-sky-300"
        : summary.state === "degraded"
          ? "border-amber-300"
          : summary.state === "disabled"
            ? "border-slate-300 opacity-70"
            : "border-slate-200";
  const statusDot =
    unavailable || summary.state === "offline"
      ? "bg-rose-500"
      : summary.state === "reconnecting"
        ? "bg-sky-500"
        : summary.state === "degraded"
          ? "bg-amber-400"
          : summary.state === "disabled" || (showRouteCheck && routeCheck.status === "unknown")
            ? "bg-slate-400"
            : "bg-emerald-500";
  const connectDisabled = summary.state === "disabled";
  const editLabel = editPending
    ? shareEditPendingLabel(share.activeEdit!, t)
    : editRejected
      ? t("dashboard.applyFailed")
      : share.canManage
        ? t("common.edit")
        : t("common.view");
  // Pending or rejected edits keep their status text; otherwise the action is an icon.
  const editShowsText = editPending || editRejected;
  const secondaryActionClass = cn(
    "inline-flex h-6 max-w-[160px] shrink-0 items-center justify-center gap-1 rounded-md border border-slate-300 bg-white text-[10px] font-semibold text-slate-700 transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50",
  );
  const iconActionClass = cn(secondaryActionClass, "w-6");
  const favorites = useShareFavorites();
  const favorite = favorites.ids.has(share.shareId);
  const favoriteLabel = t(favorite ? "dashboard.favoriteRemove" : "dashboard.favoriteAdd");

  const openShareDrawer = React.useCallback(() => {
    if (!standalone && !(focused && focus.target?.source === "share-link")) focus.setFocus({
      kind: "share",
      id: share.shareId,
      source: "client-board",
    });
    onOpen(share);
  }, [focus, focused, onOpen, share, standalone]);

  React.useEffect(() => {
    if (!focused || (!standalone && focus.target?.source === "client-board")) return;
    cardRef.current?.scrollIntoView({
      behavior: preferredScrollBehavior(),
      block: focus.target?.source === "share-link" ? "center" : "nearest",
      inline: "center",
    });
  }, [focus.target?.source, focused, standalone]);

  return (
    <Card
      ref={cardRef}
      data-share-id={share.shareId}
      className={`w-full min-w-0 overflow-visible rounded-xl border bg-white p-0 shadow-sm transition-[border-color,box-shadow,opacity] hover:border-primary/35 ${focused ? "border-primary ring-2 ring-primary/20" : related ? "border-primary/35" : stateTone} ${dimmed ? "opacity-40" : "opacity-100"}`}
      onMouseDown={(event) => {
        pointerDownRef.current = { x: event.clientX, y: event.clientY };
      }}
      onClick={(event) => {
        if (!shouldOpenShareCard(event, pointerDownRef.current)) return;
        pointerDownRef.current = null;
        openShareDrawer();
      }}
    >
      <Card.Content className="grid min-h-[150px] min-w-0 cursor-pointer select-text grid-rows-[auto_auto_1fr] gap-2.5 p-3">
        <div className="grid min-w-0 gap-1">
          <div className="@container/header flex min-w-0 flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 flex-1 basis-20 flex-wrap items-center gap-x-1.5 gap-y-1">
              <span
                role="img"
                aria-label={dotTitle}
                className={`h-2 w-2 shrink-0 rounded-full ${statusDot}`}
                title={dotTitle}
              />
              <strong
                className="min-w-0 max-w-max flex-1 basis-8 truncate text-sm font-semibold text-foreground"
                title={title}
              >
                {title}
              </strong>
              <VerificationBadge value={share.marketVerification} />
              {providerLogos.length > 0 ? (
                <span className="inline-flex shrink-0 items-center gap-1">
                  {providerLogos.map((entry) => (
                    <ShareProviderLogo
                      key={entry.key}
                      provider={entry.provider}
                      fallbackApp={entry.app}
                      size={16}
                    />
                  ))}
                </span>
              ) : null}
            </div>
            <div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-1">
              <ShareCardLinkButton shareId={share.shareId} />
              {canConnectShare(share) && (
                <button
                  type="button"
                  data-no-row-drawer
                  data-connect-share
                  disabled={connectDisabled}
                  aria-label={t("dashboard.connectAction")}
                  title={connectDisabled ? issue || t("common.disabled") : t("dashboard.connectAction")}
                  className={iconActionClass}
                  onClick={(event) => {
                    event.stopPropagation();
                    if (!connectDisabled) onConnect(share);
                  }}
                >
                  <Link2 className="h-3 w-3" aria-hidden />
                </button>
              )}
              <button
                type="button"
                data-no-row-drawer
                disabled={editPending}
                aria-label={editLabel}
                title={
                  editRejected
                    ? share.activeEdit?.errorMessage ||
                      t("dashboard.applyFailedFallback")
                    : editLabel
                }
                className={editShowsText ? cn(secondaryActionClass, "shrink px-2") : iconActionClass}
                onClick={(event) => {
                  event.stopPropagation();
                  if (!editPending) onEdit(share);
                }}
              >
                {share.canManage ? (
                  <Pencil className="h-3 w-3" aria-hidden />
                ) : (
                  <Eye className="h-3 w-3" aria-hidden />
                )}
                {editShowsText ? <span className="truncate">{editLabel}</span> : null}
              </button>
              {favorites.enabled ? (
                <button
                  type="button"
                  data-no-row-drawer
                  data-favorite-share
                  aria-pressed={favorite}
                  aria-label={favoriteLabel}
                  title={favoriteLabel}
                  className={iconActionClass}
                  onClick={(event) => {
                    event.stopPropagation();
                    void favorites.toggle(share.shareId);
                  }}
                >
                  <Star className={cn("h-3 w-3", favorite ? "fill-amber-400 text-amber-500" : "")} aria-hidden />
                </button>
              ) : null}
            </div>
          </div>
          {share.userBlocked && <p className="text-xs text-amber-800">{locale.startsWith("zh") ? "当前账号已被禁止使用此 Share" : "Your account is blocked from this Share"}</p>}
          <ShareCapabilitySummary operations={share.grantCapabilityPolicy && !share.canManage
            ? Object.values(share.userGrants ?? {}).find(grant => grant.active)?.effectiveOperations : undefined} />
          {description ? (
            <span
              className="block truncate text-[10px] text-muted-foreground"
              title={description}
            >
              {description}
            </span>
          ) : null}
        </div>

        <ShareProviderStatusPanel view={providerPanelView} wrapPrimaryLine />
        {!standalone && <ShareAccountForecast share={share} locale={locale} onEdit={() => onEdit(share, true)} />}
        <ShareGatewayCooldown items={share.gatewayCooldowns} locale={locale} t={t} />

        <div className="grid content-start gap-2 text-[11px]">
          <div className="grid grid-cols-2 gap-2">
            <div className="min-w-0">
              {visibleUsage(share.subscriptionUsage).length ? (
                <ShareMetricDialog
                  label={t("dashboard.usage")}
                  value={usageText}
                  openLabel={t("dashboard.usageOpen")}
                  heading={`${t("dashboard.usage")} · ${title}`}
                >
                  <ShareMetricRow
                    label={t("dashboard.totalTokens")}
                    value={`${compactTokens(tokensUsed)} / ${isUnlimited(tokenLimit) ? t("common.unlimited") : compactTokens(tokenLimit)}`}
                  />
                  <SubscriptionUsageMeters
                    usage={share.subscriptionUsage}
                    className="border-t border-slate-200 pt-4"
                  />
                </ShareMetricDialog>
              ) : (
                <>
                  <span className="block text-muted-foreground">
                    {t("dashboard.usage")}
                  </span>
                  <strong
                    className="tabular-nums"
                    title={isUnlimited(tokenLimit) ? t("common.unlimited") : undefined}
                  >
                    {usageText}
                  </strong>
                </>
              )}
              {usagePercent != null ? (
                <div className="mt-1 h-1 overflow-hidden rounded-full bg-slate-100">
                  <div
                    className={`h-full rounded-full ${usagePercent >= 90 ? "bg-rose-500" : "bg-primary/70"}`}
                    style={{ width: `${usagePercent}%` }}
                  />
                </div>
              ) : null}
            </div>
            <div className="min-w-0" title={parallelTitle}>
              <span className="block text-muted-foreground">
                {t("dashboard.parallel")}
              </span>
              <strong className="cursor-help tabular-nums">
                {activeRequests}
                {isUnlimited(parallelLimit) ? null : (
                  <span className="text-muted-foreground">/{parallelLimit || 0}</span>
                )}
              </strong>
            </div>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <div className="min-w-0">
              <span className="block text-muted-foreground">
                {t(neverExpires ? "dashboard.shareAge" : "dashboard.expires")}
              </span>
              <strong className="tabular-nums" title={expiryHint}>
                {expiryLabel}
              </strong>
            </div>
            <ShareAvailabilityMetric share={share} />
          </div>
          <div className="grid grid-cols-2 gap-2">
            <div className="min-w-0">
              <span className="block text-muted-foreground">
                {t("dashboard.response")}
              </span>
              <strong
                className={`block truncate tabular-nums font-medium ${latencyResponseToneClass(averageLatency)}`}
                title={formatLatencySeconds(averageLatency)}
              >
                {formatLatencySeconds(averageLatency)}
              </strong>
            </div>
            <ShareMetricDialog
              label={t("dashboard.ttftTps")}
              value={formatTtftTps(performance)}
              openLabel={t("dashboard.ttftTpsOpen")}
              heading={`${t("dashboard.ttftTps")} · ${title}`}
            >
              <section className="grid min-w-0 gap-1.5">
                <ShareMetricRow label="TTFT" value={formatLatencySeconds(performance.medianTtftMs)} />
                <ShareMetricRow label="TPS" value={formatTps(performance.medianTps)} />
                <p className="text-xs leading-relaxed text-muted-foreground">
                  {t("dashboard.ttftTpsHint", {
                    ttftSamples: performance.ttftSampleCount,
                    tpsSamples: performance.tpsSampleCount,
                  })}
                </p>
              </section>
              <section className="grid min-w-0 gap-1.5 border-t border-slate-200 pt-4">
                <ShareMetricRow
                  label={t("dashboard.shareThroughput")}
                  value={shareOutputThroughput(share, apps.length === 1 ? app : null)}
                />
                <p className="text-xs leading-relaxed text-muted-foreground">
                  {t("dashboard.shareThroughputHint")}
                </p>
              </section>
            </ShareMetricDialog>
          </div>
        </div>
        {rentalFooter ?? <ClientShareMarketEntryButton shareId={share.shareId} />}
        <ShareOfferRow offer={offer} locale={locale} />
      </Card.Content>
    </Card>
  );
});
