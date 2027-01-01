"use client";

import { useBuddyCreditClock } from "@/lib/use-buddy-credit-clock";
import { MarketCatalogButton } from "../share-catalog-panel";
import { ShareAvailabilityMetric } from "@/components/dashboard/share-availability-metric";
import * as React from "react";
import { ShareTerminationRowAction } from "@/components/market/share-termination-dialog";
import { ShareProviderStatusPanel } from "@/components/dashboard/share-provider-status-panel";
import { ShareMetricDialog } from "@/components/dashboard/share-metric-dialog";
import { SubscriptionUsageMeters } from "@/components/dashboard/subscription-usage-meters";
import { MarketProviderLogos } from "@/components/dashboard/share-market/market-share-identity";
import { ShareCardLinkButton } from "../share-card-link-button";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { listingOccupancyCounts } from "./owner-workspace-utils";
import { VerifiedClientsLine } from "./verified-clients";
import type { ShareMarketListing, ShareMarketSeat } from "@/lib/types";
import { formatTokenMillions } from "@/lib/token-units";
import { formatUsdLimit } from "@/lib/share-value-quota";
import { subscriptionUsageSummary } from "@/lib/subscription-usage";
import { modelHealthState } from "@/lib/share-health";
import { cn } from "@/lib/utils";
import {
  formatSeatPrice,
  formatSeatValueDiscount,
  isSeatIdle,
  listingPriceSummary,
  marketProviderStatusView,
  seatValueDiscount,
} from "@/components/dashboard/share-market/market-utils";
import { marketShareCardSeatPreview } from "@/components/dashboard/share-market/buyer-catalog-utils";
import { USD_SEAT_PARALLEL_CAP } from "@/components/dashboard/share-market/seat-value-quota";
import { MarketShareCardMetric } from "./card-metric";
export { MARKET_SHARE_CARD_GRID_CLASS, MarketShareCardMetric } from "./card-metric";

export function listingPerformanceValue(listing: Pick<ShareMarketListing, "performance">) {
  const ttft = listing.performance.averageTtftMs == null
    ? "-"
    : `${(listing.performance.averageTtftMs / 1_000).toFixed(2)}s`;
  const tps = listing.performance.averageTps == null
    ? "-"
    : listing.performance.averageTps.toFixed(1);
  return { ttft, tps, label: `${ttft} / ${tps === "-" ? "-" : `${tps} tok/s`}` };
}

export function listingSuccessRate({ performance }: Pick<ShareMarketListing, "performance">, locale: string) {
  const samples = performance.outcomeCount ?? 0;
  return samples >= 20
    ? (((performance.successCount ?? 0) / samples) * 100).toFixed(1) + "%"
    : (locale.startsWith("zh") ? "样本不足" : "Few samples");
}

export function listingCardId(prefix: string, shareId: string) {
  return `share-market-${prefix}-${shareId}`;
}

export function shouldOpenMarketShareCard(
  event: React.MouseEvent<HTMLElement>,
  pointerDown: { x: number; y: number } | null,
) {
  if (pointerDown) {
    const deltaX = Math.abs(event.clientX - pointerDown.x);
    const deltaY = Math.abs(event.clientY - pointerDown.y);
    if (deltaX > 4 || deltaY > 4) return false;
  }
  const selection = window.getSelection();
  if (selection && !selection.isCollapsed && selection.toString().trim()) return false;
  const target = event.target as HTMLElement | null;
  if (target?.closest("button,a,input,textarea,label,[data-no-card-open],[data-no-row-drawer],[data-no-row-toggle]")) return false;
  return true;
}

type Translate = ReturnType<typeof useLocaleText>["t"];

/** "US$10 API value/month · 4 parallel · 12h trial", in the seat's own units. */
function compactSeatTerms(
  seat: Pick<ShareMarketSeat, "parallelLimit" | "tokenLimit" | "valueQuota" | "tokenPeriod" | "isFree" | "trialHours">,
  locale: string,
  t: Translate,
  discountLabel?: string | null,
) {
  const period = t(`shareMarket.period.${seat.tokenPeriod}`);
  const quota = seat.valueQuota
    ? `${t("shareMarket.quota.usdAmount", { amount: formatUsdLimit(seat.valueQuota.limitUsdMicros) })}/${period}`
    : seat.tokenLimit == null
      ? t("shareSeatTerms.unlimitedQuota")
      : `${formatTokenMillions(seat.tokenLimit, locale)}/${period}`;
  // A USD-equivalent seat never runs more than USD_SEAT_PARALLEL_CAP requests at once.
  const limit = seat.valueQuota
    ? Math.min(seat.parallelLimit ?? USD_SEAT_PARALLEL_CAP, USD_SEAT_PARALLEL_CAP)
    : seat.parallelLimit;
  const parallel = limit == null ? t("shareSeatTerms.unlimitedParallel") : t("shareSeatTerms.parallel", { value: limit });
  const trial = !seat.isFree && seat.trialHours ? t("shareSeatTerms.trial", { hours: seat.trialHours }) : "";
  return [quota, parallel, discountLabel, trial].filter(Boolean).join(" · ");
}

export function CatalogSeatPreview({
  seat,
  onSelect,
  onRent,
  interactive = true,
  mine = false,
  attention = false,
}: {
  seat: ShareMarketSeat;
  onSelect?: () => void;
  onRent?: () => void;
  interactive?: boolean;
  mine?: boolean;
  attention?: boolean;
}) {
  const { locale, t } = useLocaleText();
  const idle = isSeatIdle(seat);
  const discount = seatValueDiscount(seat);
  const showRent = idle && !!onRent && !mine && seat.canRent !== false;
  const terms = compactSeatTerms({...seat, parallelLimit:seat.effectiveParallelLimit ?? seat.parallelLimit, trialHours:seat.viewerTrialSeconds==null?seat.trialHours:Number((seat.viewerTrialSeconds/3600).toFixed(2))}, locale, t, discount ? formatSeatValueDiscount(discount, locale) : null);
  const className = cn(
    "grid min-w-0 items-center gap-2 rounded px-1.5 py-1 text-left text-[11px]",
    mine
      ? "grid-cols-[auto_auto_minmax(0,1fr)_auto] bg-sky-50"
      : showRent
        ? "grid-cols-[auto_minmax(0,1fr)_auto_auto]"
        : "grid-cols-[auto_minmax(0,1fr)_auto]",
  );
  const body = (
    <>
      <span className="max-w-24 truncate font-semibold text-slate-700" title={seat.plan?.name}>{seat.plan?.name || "#"+seat.position}{(seat.stock??1)>1 && " × "+seat.stock}</span>
      {mine ? (
        <span className={cn("shrink-0 text-[10px] font-semibold", attention ? "text-amber-800" : "text-sky-800")}>
          {t("shareMarket.catalog.mineSeat")}
        </span>
      ) : null}
      <span className="flex min-w-0 items-center gap-1">
        <span className="truncate text-slate-500" title={terms}>{terms}</span>
        {seat.plan?.addon && <span className="shrink-0 font-medium text-sky-800">{locale.startsWith("zh") ? "可加量" : "Add-ons"}</span>}
        {!seat.isFree && seat.terminationTerms?.earlyTermination === "forbidden" ? (
          <span className="shrink-0 rounded bg-amber-50 px-1 text-[10px] font-medium leading-4 text-amber-800" title={t("shareSeatTerms.noEarlyEndHint")}>
            {t("shareSeatTerms.noEarlyEndTag")}
          </span>
        ) : null}
      </span>
      <strong className="shrink-0 tabular-nums text-slate-800">
        {formatSeatPrice(seat, locale, t("shareMarket.free"), t("market.day"), t("market.month"))}
      </strong>
      {showRent ? (
        <button
          type="button"
          data-no-card-open
          className="shrink-0 rounded-md border border-slate-300 bg-white text-slate-900 shadow-sm hover:border-slate-400 hover:bg-slate-50 active:bg-slate-100 px-2 py-0.5 text-[10px] font-semibold focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary"
          onClick={(event) => {
            event.stopPropagation();
            onRent();
          }}
        >
          {t("shareMarket.rent")}
        </button>
      ) : null}
    </>
  );
  return (
    <div
      role={interactive ? "button" : undefined}
      tabIndex={interactive ? 0 : undefined}
      aria-haspopup={interactive ? "dialog" : undefined}
      data-no-card-open={interactive || undefined}
      data-catalog-seat={seat.id}
      className={cn(
        className,
        interactive
          ? "cursor-pointer hover:bg-slate-50 active:bg-slate-100 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary"
          : null,
      )}
      onClick={interactive ? (event) => {
        event.stopPropagation();
        onSelect?.();
      } : undefined}
      onKeyDown={interactive ? (event) => {
        // A nested Rent button owns its keyboard activation, not the seat row.
        if (event.target !== event.currentTarget) return;
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) onSelect?.();
        }
      } : undefined}
    >
      {body}
    </div>
  );
}

export function CatalogSeatPreviewList({
  listing,
  onOpen,
  onRent,
  preferredSeatIds,
  seats,
  showHint = true,
  mineSeatIds,
  attentionSeatIds,
}: {
  listing: ShareMarketListing;
  onOpen?: (seat?: ShareMarketSeat) => void;
  onRent?: (seat: ShareMarketSeat) => void;
  preferredSeatIds?: string[];
  seats?: ShareMarketSeat[];
  showHint?: boolean;
  mineSeatIds?: string[];
  attentionSeatIds?: string[];
}) {
  const { t } = useLocaleText();
  const mineIds = new Set(mineSeatIds ?? preferredSeatIds ?? []);
  const attentionIds = new Set(attentionSeatIds ?? []);
  const source = seats ?? listing.seats.filter(isSeatIdle);
  const { preview, hiddenCount, idleHiddenCount, idleCount } = marketShareCardSeatPreview(
    source,
    preferredSeatIds,
  );
  const catalogIdleCount = listing.seats.filter(isSeatIdle).length;
  const hint = !showHint
    ? null
    : idleHiddenCount > 0
      ? t("shareMarket.catalog.moreSeats", { count: idleHiddenCount })
      : hiddenCount > 0
        ? t("shareMarket.catalog.moreSeatsTotal", { count: hiddenCount })
        : !catalogIdleCount
          ? t("shareMarket.catalog.full")
          : null;
  return (
    <div className="grid content-start gap-0.5 border-t border-slate-100 pt-1.5">
      {preview.map((seat) => (
        <CatalogSeatPreview
          key={seat.id}
          seat={seat}
          onSelect={() => onOpen?.(seat)}
          onRent={onRent ? () => onRent(seat) : undefined}
          interactive={!!onOpen}
          mine={mineIds.has(seat.id)}
          attention={attentionIds.has(seat.id)}
        />
      ))}
      {hint ? (
        onOpen ? (
          <button
            type="button"
            className={cn(
              "rounded px-1.5 text-left active:bg-slate-50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary",
              idleCount
                ? "pt-1 text-[10px] font-medium text-accent hover:underline"
                : "py-2 text-xs text-slate-500",
            )}
            onClick={() => onOpen()}
          >
            {hint}
          </button>
        ) : (
          <p className={cn("px-1.5", idleCount ? "pt-1 text-[10px] font-medium text-slate-500" : "py-2 text-xs text-slate-500")}>
            {hint}
          </p>
        )
      ) : null}
    </div>
  );
}

export function MarketShareCard({
  listing,
  displaySeats,
  focused = false,
  muted = false,
  attention = false,
  rented = false,
  workspace,
  footer,
  onOpen,
}: {
  listing: ShareMarketListing;
  displaySeats?: ShareMarketSeat[];
  focused?: boolean;
  muted?: boolean;
  attention?: boolean;
  rented?: boolean;
  workspace: "catalog" | "listing";
  footer?: React.ReactNode;
  onOpen: (seat?: ShareMarketSeat) => void;
}) {
  const { locale, t } = useLocaleText();
  const pointerDownRef = React.useRef<{ x: number; y: number } | null>(null);
  const performance = listingPerformanceValue(listing);
  const samples = listing.performance.outcomeCount ?? 0;
  const successRate = listingSuccessRate(listing, locale);
  const { state } = modelHealthState(listing.liveModelHealthStatus ?? listing.modelHealthStatus);
  const unavailable = state === "unavailable";
  useBuddyCreditClock(listing.appCapabilities.map(app => app.quota));
  const providerView = marketProviderStatusView(listing, locale, {
    unknown: t("shareMarket.catalog.providerUnknown"),
    passthrough: t("shareMarket.modelPassthrough"),
  });
  const subdomain = listing.subdomain?.trim() || listing.shareName;
  const usage = workspace === "listing" ? subscriptionUsageSummary(listing.subscriptionUsage, locale) : undefined;
  const counts = listingOccupancyCounts(listing);
  const price = listingPriceSummary(listing, locale, t("shareMarket.free"), t("market.day"), t("market.month"));
  const priceLabel = price.isFrom
    ? t("shareMarket.catalog.fromPrice", { price: price.price })
    : price.price;
  const performanceWarning = listing.performance.ttftSampleCount + listing.performance.tpsSampleCount
    ? undefined
    : t("shareMarket.catalog.thinSamples");
  const occupancyLabel = listing.status === "closed"
    ? t("shareMarket.closed")
    : listing.shareOnline && listing.serviceState === "unavailable"
      ? t("shareMarket.blockReason.service_unavailable")
      : t("shareMarket.catalog.occupancy", { idle: counts.idle, total: counts.total || listing.seats.length });
  return (
    <article
      id={listingCardId(workspace, listing.shareId)}
      className={cn(
        "grid min-h-[15rem] min-w-0 scroll-mt-20 select-text grid-rows-[auto_auto_auto_auto_1fr] gap-2.5 rounded-xl border p-3 shadow-sm",
        "cursor-pointer transition-[border-color,box-shadow,background-color] hover:border-primary/35",
        muted || (!counts.idle && !attention && !rented) ? "bg-slate-50" : "bg-white",
        focused
          ? "border-primary ring-2 ring-primary/20"
          : attention
            ? "border-amber-300 ring-1 ring-amber-200"
            : listing.shareOnline
              ? "border-slate-200"
              : "border-rose-200",
      )}
      onMouseDown={(event) => {
        pointerDownRef.current = { x: event.clientX, y: event.clientY };
      }}
      onClick={(event) => {
        if (!shouldOpenMarketShareCard(event, pointerDownRef.current)) return;
        pointerDownRef.current = null;
        onOpen();
      }}
    >
      <header className="flex min-w-0 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <span
            className={cn("h-2 w-2 shrink-0 rounded-full", !listing.shareOnline || unavailable ? "bg-rose-500" : state === "degraded" ? "bg-amber-400" : "bg-emerald-500")}
            title={unavailable ? t("availability.now") : listing.shareOnline ? listing.shareStatus : t("shareMarket.blockReason.share_offline")}
          />
          <MarketProviderLogos source={listing} />
          <button
            type="button"
            className="min-w-0 truncate rounded font-mono text-xs font-semibold text-foreground hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            title={subdomain}
            aria-label={`${subdomain} · ${t("shareMarket.catalog.details")}`}
            aria-haspopup="dialog"
            onClick={() => onOpen()}
          >
            {subdomain}
          </button>
          <ShareCardLinkButton shareId={listing.shareId} />
          {/* The seller's public label: the card stands for the seller's account. */}
          <ViolationBadge count={listing.violations30d} />
        </div>
        {/* Price sits where the eye lands first: it is the one number every rider compares. */}
        <strong
          className="shrink-0 whitespace-nowrap text-[13px] font-semibold tabular-nums text-slate-900"
          title={priceLabel}
        >
          {priceLabel}
        </strong>
      </header>
      <ShareProviderStatusPanel view={providerView} wrapPrimaryLine />
      <p className="flex min-w-0 items-center gap-2 text-[11px]">
        <strong className={cn(
          "shrink-0 whitespace-nowrap font-semibold tabular-nums",
          counts.idle ? "text-slate-700" : "text-slate-400",
        )}>
          {occupancyLabel}
        </strong>
        <MarketCatalogButton listing={listing} />

        {!listing.shareOnline ? (
          <span className="min-w-0 truncate text-rose-700" title={t("shareMarket.catalog.offlineHint")}>
            {t("shareMarket.catalog.offlineHint")}
          </span>
        ) : null}
      </p>
      <div className="min-w-0">
        <div className="grid grid-cols-2 gap-2">
          <ShareAvailabilityMetric share={listing} />
          <dl className="min-w-0">
            <MarketShareCardMetric
              label={t("shareSeatTerms.performanceLabel")}
              value={performance.label + " · " + successRate}
              title={t("shareMarket.catalog.performanceSamples", { ttft: listing.performance.ttftSampleCount, tps: listing.performance.tpsSampleCount }) + " · " + (locale.startsWith("zh") ? "近 24 小时请求成功率" : "24h request success") + " (" + samples + ")"}
              warning={performanceWarning}
            />
          </dl>
        </div>
        {usage ? (
          <div className="mt-2">
            <ShareMetricDialog
              label={t("dashboard.subscription.title")}
              value={
                <span className={cn("whitespace-nowrap", usage.over && "text-amber-700")}>
                  {t("dashboard.subscription.window", { days: usage.days })} {usage.value}
                </span>
              }
              openLabel={t("dashboard.usageOpen")}
              heading={`${t("dashboard.subscription.title")} · ${subdomain}`}
            >
              <SubscriptionUsageMeters usage={listing.subscriptionUsage} />
            </ShareMetricDialog>
          </div>
        ) : null}
        <VerifiedClientsLine apps={listing.appCapabilities} className="mt-2" />
      </div>
      <div className="grid min-w-0 content-start">
        <CatalogSeatPreviewList listing={listing} seats={displaySeats ?? listing.seats} onOpen={onOpen} />
        {footer}
      </div>
      {workspace === "listing" && <ShareTerminationRowAction shareId={listing.shareId} />}
    </article>
  );
}
