"use client";
import { MaintenanceLine } from "@/components/market/maintenance";

import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import { MarketNetwork } from "@/components/market/guide/market-network";
import { PublicItemList } from "@/components/market/public-item-list";
import { useBuddyCreditClock } from "@/lib/use-buddy-credit-clock";
import { ShareAvailabilityMetric } from "@/components/dashboard/share-availability-metric";
import { canConnectShare } from "@/lib/share-onboarding";
import { useCatalogMinePreference } from "@/lib/use-market-tab-preference";
import { replaceCurrentSearch } from "@/lib/url-search";
import { requestFilterSummary } from "@/lib/provider-request-filter";
import * as React from "react";
import Link from "next/link";
import { Alert, Button, Drawer, toast } from "@heroui/react";
import { MessageCircle, Settings2 } from "lucide-react";
import { readShareCheckoutRecovery } from "@/lib/share-checkout-recovery";
import { useQuotaActor } from "./seat-value-quota";
import { useAuth } from "@/components/auth/auth-provider";
import { useClientChat } from "@/components/chat/client-chat";
import { MarketAccessDialog } from "@/components/common/seller-approval-dialog";
import { ShareProviderStatusPanel } from "@/components/dashboard/share-provider-status-panel";
import { ViolationBadge } from "@/components/dashboard/violation-badge";
import { MARKET_SHARE_CARD_GRID_CLASS, MarketShareCard, MarketShareCardMetric, listingCardId, listingSuccessRate } from "./market-share-card";
import { ShareModelHealthHeatmap } from "@/components/dashboard/share-model-health-heatmap";
import { ListingPricingCard } from "./listing-pricing-card";
import { drawerDialogClassName } from "@/components/dashboard/share-dashboard-utils";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getShareMarketRentedListings } from "@/lib/api";
import { shareMarketTenantHref } from "@/lib/dashboard-nav";
import type { MessageKey } from "@/lib/i18n";
import type { MarketEligibility, ShareMarketCatalog, ShareMarketListing, ShareProviderCategory, ShareMarketSeat, ShareView } from "@/lib/types";
import { cn } from "@/lib/utils";
import { formatSeatPrice, formatSeatQuota, isSeatIdle, marketProviderStatusView, subscriptionStatusKey } from "./market-utils";
import {
  catalogOwnerOptions,
  filterMarketListings,
  groupPlans,
  isImmediatelyRentable,
  listingMatchesFamily,
  MARKET_CATALOG_PAGE_SIZE,
  pageForShareId,
  paginateListings,
  shareSeatBuyerAction,
  sortCatalogListings,
  type MarketCatalogSort,
  type ShareSeatBuyerAction,
} from "./buyer-catalog-utils";
import { useShareRentals } from "./use-share-rentals";
import { ShareRentalHistory } from "./share-rental-history";
import { rentalPrice } from "./rental-controls";
import { rentalTermText } from "./share-rental-detail";
import { needsRentalAttention } from "./subscription-utils";
import { scrollToRentalHistory } from "@/lib/rental-navigation";
import { ClientShareRecoveryCards, useCatalogRentals } from "../client-share-market";
import { preloadOnIntent } from "@/components/common/lazy-module";
import { CatalogRefreshButton } from "../market-refresh-button";
import { DashboardDataProvider, useDashboardData } from "../dashboard-data";
import { ShareCard } from "../share-card";
import { ShareEditDialog } from "../share-edit-dialog";
import { ShareConnectDialog } from "../share-connect-dialog";
import { SeatDiscountNote } from "./seat-value-quota";
import { RentalQuotaPanel } from "./rental-quota";
import { MarketListingFilters } from "./market-listing-filters";
import { MarketPagination } from "./market-pagination";
import { useShareSeatCheckout, type ShareCheckoutSeat } from "./share-seat-checkout";

type SeatOffer = { seat: ShareMarketSeat; action: ShareSeatBuyerAction };
type SelectedListing = { listingId: string; seatId?: string };
type Translate = ReturnType<typeof useLocaleText>["t"];

const rentReasonKeys = {
  owner: "shareMarket.blockReason.owner",
  already_renting: "shareMarket.blockReason.already_renting",
  direct_access: "shareMarket.blockReason.direct_access",
  login_required: "shareMarket.blockReason.login_required",
  share_unavailable: "shareMarket.blockReason.share_unavailable",
  share_offline: "shareMarket.blockReason.share_offline",
  runtime_syncing: "shareMarket.blockReason.runtime_syncing",
  share_expired: "shareMarket.blockReason.share_expired",
  share_upgrade_required: "shareMarket.blockReason.share_upgrade_required",
  ledger_unavailable: "shareMarket.blockReason.ledger_unavailable",
  share_tokens_exhausted: "shareMarket.blockReason.share_tokens_exhausted",
  model_unavailable: "shareMarket.blockReason.model_unavailable",
  app_unavailable: "shareMarket.blockReason.app_unavailable",
  provider_unavailable: "shareMarket.blockReason.provider_unavailable",
  service_unavailable: "shareMarket.blockReason.service_unavailable",
  seat_unavailable: "shareMarket.blockReason.seat_unavailable",
  approval_required: "shareMarket.blockReason.approval_required",
  access_required: "shareMarket.blockReason.access_required",
  unavailable: "shareMarket.blockReason.unavailable",
} satisfies Record<string, MessageKey>;

function rentBlockReason(reason: string | undefined, t: Translate) {
  return t(reason && Object.hasOwn(rentReasonKeys, reason) ? rentReasonKeys[reason as keyof typeof rentReasonKeys] : rentReasonKeys.unavailable);
}

function seatActionLabel(offer: SeatOffer, t: Translate) {
  if (offer.action === "rent") return t("shareMarket.rent");
  if (offer.action === "approval") return t(offer.seat.eligibility.request ? "marketApproval.requested" : "marketApproval.apply");
  if (offer.action === "login") return t("nav.login");
  return t("shareMarket.unavailable");
}

function seatQuota(seat: ShareMarketSeat, locale: string, t: Translate) {
  return formatSeatQuota(seat, locale, t("common.unlimited"), (period) => t(`shareMarket.period.${period}`), (amount) => t("shareMarket.quota.usdAmount", { amount }));
}

function seatsToChoose(offers: SeatOffer[]) {
  const direct = offers.filter(({ action }) => isImmediatelyRentable(action));
  return direct.length ? direct : offers.filter(({ action }) => action === "approval");
}

function ListingCard({ listing, offers, focused, busy, onOpen, onAction, onManage }: {
  listing: ShareMarketListing;
  offers: SeatOffer[];
  focused: boolean;
  busy: boolean;
  onOpen: (seat?: ShareMarketSeat) => void;
  onAction: (offer: SeatOffer) => void;
  onManage?: () => void;
}) {
  const { t } = useLocaleText();
  const choices = seatsToChoose(offers);
  const rentCount = offers.filter(({ action }) => isImmediatelyRentable(action)).reduce((n,o)=>n+(o.seat.stock??1),0);
  const singleChoice = choices.length === 1 ? choices[0] : undefined;
  const status = rentCount
    ? t("shareMarket.catalog.rentableSeats", { count: rentCount })
    : choices.length ? t("shareMarket.catalog.approvalRequired")
      : listing.viewerSubscriptionId ? t("shareMarket.catalog.rented")
        : listing.isOwner ? t("shareMarket.workspace.selling")
          : rentBlockReason(offers.find(({ seat }) => isSeatIdle(seat))?.seat.rentBlockReason
            ?? offers[0]?.seat.rentBlockReason, t);
  return (
    <MarketShareCard
      workspace="catalog"
      listing={listing}
      displaySeats={(choices.length ? choices : offers).map(o => o.seat)}
      focused={focused}
      rented={!!listing.viewerSubscriptionId}
      onOpen={onOpen}
      footer={(
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-2 gap-y-1 pt-1">
          <MaintenanceLine plan={listing.maintenance} shop />
          <span className={cn("text-xs font-medium", rentCount ? "text-emerald-700" : choices.length ? "text-amber-800" : "text-slate-600")}>{status}</span>
          {listing.viewerSubscriptionId ? (
            <Link href={shareMarketTenantHref(listing.viewerSubscriptionId)} className="button button--outline h-9 shrink-0 whitespace-nowrap">{t("shareRent.receipt.open")}</Link>
          ) : listing.isOwner && onManage ? (
            <Button size="sm" variant="outline" className="h-9" onPress={onManage}>{t("shareMarket.workspace.selling")}</Button>
          ) : choices.length ? (
            <Button size="sm" variant="primary" className="h-9" isDisabled={busy}
              onPress={() => singleChoice ? onAction(singleChoice) : onOpen()}>
              {singleChoice ? seatActionLabel(singleChoice, t) : t("shareMarket.catalog.chooseSeat")}
              {singleChoice && (singleChoice.seat.stock ?? 1) === 1 && listing.seats.length > 1 ? ` #${singleChoice.seat.position}` : null}
            </Button>
          ) : null}
        </div>
      )}
    />
  );
}

/** One plan to compare: name and price first, then the numbers as chips. */
function SeatChoice({ offer, selected, onSelect }: { offer: SeatOffer; selected: boolean; onSelect: () => void }) {
  const { locale, t } = useLocaleText();
  const { seat, action } = offer;
  const ready = isImmediatelyRentable(action);
  const stock = seat.stock ?? 1;
  const trialHours = seat.isFree ? 0 : seat.viewerTrialSeconds == null ? seat.trialHours ?? 0 : Number((seat.viewerTrialSeconds / 3600).toFixed(2));
  const addon = seat.plan?.addon;
  const terms = [
    t("shareMarket.parallelShort", { value: seat.effectiveParallelLimit ?? seat.parallelLimit ?? "∞" }),
    seat.pricingModel === "prepaid_calendar_month" ? t("shareMarket.serviceDuration.monthlyManaged")
      : seat.serviceDurationDays == null ? t("shareMarket.serviceDuration.permanent")
      : t("shareMarket.serviceDuration.daysValue", { count: seat.serviceDurationDays }),
    ...(trialHours > 0 ? [t("rental.seat.trial", { hours: trialHours })] : []),
  ];
  return (
    <button type="button" aria-pressed={selected} onClick={onSelect}
      className={cn(
        "grid w-full min-w-0 gap-2 rounded-xl border px-3 py-3 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
        selected ? "border-sky-400 bg-sky-50" : "border-input bg-white hover:border-slate-400 hover:bg-slate-50",
      )}>
      <span className="flex min-w-0 items-baseline justify-between gap-3">
        <strong className="min-w-0 break-words text-sm font-semibold text-slate-900">{seat.plan?.name || `#${seat.position}`}</strong>
        <strong className="shrink-0 text-base font-semibold tabular-nums text-slate-900">{formatSeatPrice(seat, locale, t("shareMarket.free"), t("market.day"), t("market.month"))}</strong>
      </span>
      <span className="text-sm font-medium tabular-nums text-slate-800">{seatQuota(seat, locale, t)}</span>
      <span className="flex min-w-0 flex-wrap gap-1.5 text-[11px] leading-4 text-slate-700">
        {terms.map((term) => <span key={term} className="rounded-md bg-slate-100 px-1.5 py-0.5 tabular-nums">{term}</span>)}
        {addon ? <span className="rounded-md bg-sky-100 px-1.5 py-0.5 tabular-nums text-sky-800">{t("rental.seat.addon", { price: "$" + (addon.priceMinor / 100).toFixed(2) })}</span> : null}
      </span>
      <span className="flex min-w-0 items-center justify-between gap-2 text-xs">
        <span className={cn("font-medium", ready ? "text-emerald-700" : action === "approval" ? "text-amber-800" : "text-slate-600")}>
          {ready ? t("shareMarket.available") : action === "approval" ? t("shareMarket.catalog.approvalRequired")
            : isSeatIdle(seat) ? rentBlockReason(seat.rentBlockReason, t) : t("shareMarket.occupied")}
          {stock > 1 ? <span className="font-normal text-slate-600"> · {t("rental.seat.stock", { count: stock })}</span> : null}
        </span>
        <SeatDiscountNote seat={seat} />
      </span>
    </button>
  );
}

export function ShareMarketBuyerCatalog({
  catalog,
  onDirectory,
  waitingForCatalog,
  authed,
  focusedShareId,
  marketProviderId,
  onClearMarketProvider,
  onChanged,
  onInteractionChange,
  onSwitchSelling,
  rememberCatalog,
  refreshing = false,
  onRefresh = onChanged,
}: {
  catalog: ShareMarketCatalog;
  onDirectory?: (query: string | null) => void;
  waitingForCatalog?: boolean;
  authed: boolean;
  focusedShareId?: string;
  marketProviderId?: string;
  onClearMarketProvider?: () => void;
  onChanged: () => Promise<void> | void;
  onInteractionChange?: (active: boolean) => void;
  onSwitchSelling?: () => void;
  refreshing?: boolean;
  onRefresh?: () => void;
  rememberCatalog?: (view: "catalog") => void;
}) {
  const { locale, t } = useLocaleText();
  const { session } = useAuth();
  const login = useQuotaActor();
  const checkoutScope = authed && session?.user?.id ? session.user.id + ":" + login : "";
  const chat = useClientChat();
  const [query, setQuery] = React.useState("");
  const [owners, setOwners] = React.useState<string[]>([]);
  const [families, setFamilies] = React.useState<ShareProviderCategory[]>([]);
  const [rentableOnly, setRentableOnly] = React.useState(false);
  const [sort, setSort] = React.useState<MarketCatalogSort>("recommended");
  const [page, setPage] = React.useState(1);
  const [selected, setSelected] = React.useState<SelectedListing | null>(null);
  const [accessTarget, setAccessTarget] = React.useState<(ShareCheckoutSeat & { eligibility: MarketEligibility }) | null>(null);
  const [showDiagnostics, setShowDiagnostics] = React.useState(false);
  const [focusedRental, setFocusedRental] = React.useState<{ shareId: string; listing?: ShareMarketListing } | null>(null);
  const focusOpened = React.useRef<string | undefined>(undefined);

  const rentals = useCatalogRentals();
  const [rememberedMine, rememberMine, scopeReady] = useCatalogMinePreference("share", session?.user?.id);
  const [selection, selectMine] = React.useState(() => {
    if (typeof window === "undefined") return undefined;
    const params = new URLSearchParams(window.location.search);
    return params.has("scope") ? params.get("scope") === "mine" : undefined;
  });
  const mine = authed && (selection ?? (!focusedShareId && !marketProviderId && rememberedMine));
  const leases = useShareRentals(mine, rentals.revision);
  React.useEffect(() => {
    if (authed && !scopeReady) return;
    if (mine) {
      onDirectory?.(null);
      return;
    }
    // A deep link and checkout recovery may reference stock beyond page one.
    if (focusedShareId || (checkoutScope && readShareCheckoutRecovery(checkoutScope))) {
      onDirectory?.("");
      return;
    }
    const filters = new URLSearchParams({ page: String(page) });
    if (marketProviderId) filters.set("provider", marketProviderId);
    if (families.length) filters.set("families", families.join(","));
    if (owners.length) filters.set("owners", owners.join(","));
    if (query.trim()) filters.set("q", query.trim());
    if (rentableOnly) filters.set("rentable", "true");
    if (sort !== "recommended") filters.set("sort", sort);
    const timer = window.setTimeout(() => onDirectory?.(filters.toString()), query ? 200 : 0);
    return () => window.clearTimeout(timer);
  }, [
    authed,
    scopeReady,
    checkoutScope,
    focusedShareId,
    mine,
    marketProviderId,
    families,
    owners,
    query,
    rentableOnly,
    sort,
    page,
    onDirectory,
  ]);
  React.useEffect(() => {
    if (mine && leases.ready) scrollToRentalHistory("share-rental-history");
  }, [mine, leases.ready]);
  const setMine = React.useCallback((selected: boolean) => {
    selectMine(selected);
    rememberCatalog?.("catalog");
    rememberMine(selected);
    replaceCurrentSearch(params => {
      params.set("view", "catalog");
      params.delete("focus");
      params.delete("section");
      params.delete("subscriptionId");
      if (selected) params.set("scope", "mine");
      else params.delete("scope");
    });
  }, [rememberCatalog, rememberMine]);
  const [recent, setRecent] = React.useState("");
  React.useEffect(() => {
    if (!recent) return;
    const timer = window.setTimeout(() => setRecent(""), 8000);
    return () => window.clearTimeout(timer);
  }, [recent]);
  const rentedIds = React.useMemo(() => {
    const ids = new Set(rentals.entries.map(item => item.shareId));
    for (const listing of catalog.listings) {
      if (listing.viewerSubscriptionId) ids.add(listing.shareId);
    }
    return ids;
  }, [catalog.listings, rentals.entries]);
  const checkout = useShareSeatCheckout({
    onPurchased: order => {
      setSelected(null);
      setRecent(order.shareId);
      setFamilies([]);
      setQuery("");
      setMine(true);
      rentals.retry();
      toast.success(t(order.state === "ready" ? "shareRent.receipt.ready" : "shareRent.receipt.pending"));
    },
    onChanged,
    onPresented: () => setSelected(null),
    onAccessRequired: (item, eligibility) => setAccessTarget({ ...item, eligibility }),
    restoreTarget: (draft) => {
      const listing = catalog.listings.find((item) => item.shareId === draft.shareId);
      const seat = listing?.seats.find((item) => item.id === draft.seatId);
      return listing && seat ? { listing, seat } : undefined;
    },
  });
  const { busySeatId, error, setError } = checkout;
  const interacting = mine || checkout.interactionActive || !!accessTarget;
  React.useEffect(() => {
    onInteractionChange?.(interacting);
    return () => onInteractionChange?.(false);
  }, [interacting, onInteractionChange]);

  const offersByListing = React.useMemo(() => new Map<string, SeatOffer[]>(catalog.listings.map((listing) => [
    listing.id,
    groupPlans(listing.seats).map((seat) => ({ seat, action: shareSeatBuyerAction(listing, seat, authed) })),
  ])), [authed, catalog.listings]);
  const rentableSeats = React.useCallback((listing: ShareMarketListing) =>
    offersByListing.get(listing.id)?.filter(({ action }) => isImmediatelyRentable(action)).map(({ seat }) => seat) ?? [],
  [offersByListing]);
  const providerListings = React.useMemo(() => catalog.listings.filter(listing => !rentedIds.has(listing.shareId) &&
    (!marketProviderId || listing.marketProviderId === marketProviderId)), [catalog.listings, marketProviderId, rentedIds]);
  const matching = React.useMemo(() => filterMarketListings(providerListings, "all", query, owners).filter((listing) =>
    !rentableOnly || rentableSeats(listing).length > 0), [owners, providerListings, query, rentableOnly, rentableSeats]);
  const filtered = React.useMemo(() => sortCatalogListings(
    matching.filter((listing) => listingMatchesFamily(listing, families)), rentableSeats, sort, catalog.recommendationMode,
  ), [catalog.recommendationMode, families, matching, rentableSeats, sort]);
  const directory = catalog.directory;
  const paged = directory
    ? {
        items: providerListings,
        page: directory.page,
        total: directory.total,
        pageCount: Math.max(1, Math.ceil(directory.total / directory.limit)),
      }
    : paginateListings(filtered, page, MARKET_CATALOG_PAGE_SIZE);
  // The server filters the list, so it is empty for sale only without any filter.
  const nothingOnSale = !error && !catalog.listings.length && !(directory?.total)
    && !query.trim() && !owners.length && !families.length && !rentableOnly && !marketProviderId;
  const focusedCatalogListing = catalog.listings.find((listing) => listing.shareId === focusedShareId);
  const rentalListing = focusedRental?.shareId === focusedShareId ? focusedRental?.listing : undefined;
  const listed = catalog.listings.find((listing) => listing.id === selected?.listingId)
    ?? (rentalListing?.id === selected?.listingId ? rentalListing : undefined);
  // The catalog holds one server page. A poll can move the open Share off it,
  // which must not close the drawer the buyer is reading.
  const lastDetail = React.useRef<ShareMarketListing | undefined>(undefined);
  React.useEffect(() => { lastDetail.current = selected ? listed ?? lastDetail.current : undefined; }, [listed, selected]);
  const detail = listed ?? (lastDetail.current?.id === selected?.listingId ? lastDetail.current : undefined);
  useBuddyCreditClock(detail?.appCapabilities.map(app => app.quota) ?? []);
  const detailOffers = detail ? offersByListing.get(detail.id) ?? detail.seats.map((seat) => ({ seat, action: shareSeatBuyerAction(detail, seat, authed) })) : [];
  const chosen = detailOffers.find(({ seat }) => seat.id === selected?.seatId);

  const openListing = React.useCallback((listing: ShareMarketListing, seat?: ShareMarketSeat) => {
    const choices = seatsToChoose(offersByListing.get(listing.id) ?? []);
    setError("");
    setShowDiagnostics(false);
    setSelected({ listingId: listing.id, seatId: seat?.id ?? (choices.length === 1 ? choices[0].seat.id : undefined) });
  }, [offersByListing, setError]);

  const missingFocusedListing = !!focusedShareId && !focusedCatalogListing;
  React.useEffect(() => {
    if (!authed || !focusedShareId || !missingFocusedListing) return;
    const controller = new AbortController();
    void getShareMarketRentedListings(controller.signal, focusedShareId).then(({ listings }) => {
      if (!controller.signal.aborted) setFocusedRental({ shareId: focusedShareId, listing: listings.find((listing) => listing.shareId === focusedShareId) });
    }).catch(() => {
      if (!controller.signal.aborted) setFocusedRental({ shareId: focusedShareId });
    });
    return () => controller.abort();
  }, [authed, focusedShareId, missingFocusedListing]);

  React.useEffect(() => {
    if (!focusedShareId) {
      focusOpened.current = undefined;
      return;
    }
    if (focusOpened.current === focusedShareId) return;
    const listing = focusedCatalogListing ?? rentalListing;
    if (!listing) return;
    focusOpened.current = focusedShareId;
    if (listing.viewerSubscriptionId) {
      setRecent(listing.shareId);
      setMine(true);
      return;
    }
    setPage(pageForShareId(filtered, focusedShareId));
    openListing(listing);
    const frame = window.requestAnimationFrame(() => document.getElementById(listingCardId("catalog", focusedShareId))?.scrollIntoView({ block: "start" }));
    return () => window.cancelAnimationFrame(frame);
  }, [filtered, focusedCatalogListing, focusedShareId, openListing, rentalListing, setMine]);

  React.useEffect(() => {
    if (!directory) setPage((current) => Math.min(current, paged.pageCount));
  }, [directory,paged.pageCount]);

  const act = (listing: ShareMarketListing, offer: SeatOffer) => {
    setError("");
    switch (offer.action) {
      case "login":
        setSelected(null);
        window.dispatchEvent(new Event("router-open-login"));
        break;
      case "approval":
        setSelected(null);
        setAccessTarget({ listing, seat: offer.seat, eligibility: offer.seat.eligibility });
        break;
      case "rent":
        void checkout.open({ listing, seat: offer.seat });
        break;
    }
  };

  if (authed && !scopeReady) return null;
  if (!mine && waitingForCatalog) return <p role="status" className="py-12 text-center text-sm text-slate-600">{t("common.loading")}</p>;
  return (
    <div className="grid min-w-0 gap-4">
      {!authed && !mine && <PublicItemList names={paged.items.map(row => row.shareName)} />}
      {!mine && marketProviderId ? (
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg bg-slate-100 px-3 py-1 text-sm">
          <span className="min-w-0 text-slate-700">{t("providers.marketFilter.share")}</span>
          <Button size="sm" variant="ghost" className="h-9" onPress={() => { setPage(1); onClearMarketProvider?.(); }}>{t("providers.marketFilter.clear")}</Button>
        </div>
      ) : null}
      {/* Retain the last snapshot between tabs, polling only in Mine. */}
      <DashboardDataProvider enabled={mine}>
        <BuyerFilters rentalIds={mine && leases.ready && !leases.failed ? new Set(leases.active.keys()) : rentedIds}
          refreshButton={<CatalogRefreshButton busy={refreshing} onRefresh={() => {
            if (authed) rentals.retry();
            onRefresh();
          }} />}
          mine={authed ? { selected: mine, count: mine && leases.ready ? leases.active.size : rentedIds.size, select: () => { setMine(true); rentals.retry(); }, all: () => { setMine(false); setFamilies([]); setPage(1); } } : undefined}
          directory={mine ? undefined : directory}
          listings={providerListings}
          matchingListings={matching}
          families={families}
          query={query}
          owners={owners}
          ownerOptions={directory ? directory.owners.map(label=>({label,value:label.toLowerCase()})) : catalogOwnerOptions(providerListings)}
          onFamiliesChange={(next) => { setRecent(""); setFamilies(next); setPage(1); }}
          onQueryChange={(next) => { setQuery(next); setPage(1); }}
          onOwnersChange={(next) => { setOwners(next); setPage(1); }}
          rentableOnly={rentableOnly}
          onRentableOnlyChange={(next) => { setRentableOnly(next); setPage(1); }}
          sort={sort}
          onSortChange={(next) => { setSort(next); setPage(1); }}
          providerRanking={catalog.recommendationMode === "on"}
        />

        {error && !detail && !checkout.interactionActive ? <Alert status="danger">{error}</Alert> : null}
        {!mine && missingFocusedListing && (!authed || (focusedRental?.shareId === focusedShareId && !rentalListing)) ? (
          <Alert status="warning">{t("shareMarket.catalog.focusUnavailable")}</Alert>
        ) : null}
        {mine && <>
          <RentedShares families={families} query={query} ids={rentedIds} model={leases} recent={recent} onChanged={onChanged} />
          <ShareRentalHistory model={leases} onChanged={() => { rentals.retry(); return onChanged(); }} />
        </>}
      </DashboardDataProvider>
      {!mine && nothingOnSale && <MarketNetwork market="share" />}
      {mine ? null : paged.items.length ? (
        <>
          <p aria-live="polite" className="text-xs tabular-nums text-slate-600">{t("shareMarket.catalog.listingCount", { count: paged.total })}</p>
          <div className={MARKET_SHARE_CARD_GRID_CLASS}>
            {paged.items.map((listing) => <ListingCard key={listing.id} listing={listing} offers={offersByListing.get(listing.id) ?? []}
              focused={focusedShareId === listing.shareId} busy={!!busySeatId}
              onOpen={(seat) => openListing(listing, seat)} onAction={(offer) => act(listing, offer)} onManage={onSwitchSelling} />)}
          </div>
          <MarketPagination page={paged.page} pageCount={paged.pageCount} onPageChange={setPage} />
        </>
      ) : (
        <div className="grid justify-items-center gap-2 rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-600">
          <p>{t(nothingOnSale ? "shareMarket.catalog.none" : "shareMarket.catalog.empty")}</p>
          {rentableOnly ? <Button size="sm" variant="outline" className="h-9" onPress={() => { setRentableOnly(false); setPage(1); }}>{t("shareMarket.catalog.availability.all")}</Button> : null}
        </div>
      )}

      <Drawer.Backdrop isOpen={!!detail && !checkout.interactionActive && !accessTarget} onOpenChange={(open) => { if (!open) setSelected(null); }}>
        <Drawer.Content placement="right">
          <Drawer.Dialog className={drawerDialogClassName}>
            <Drawer.CloseTrigger />
            {detail ? (
              <>
                <Drawer.Header>
                  <Drawer.Heading className="min-w-0 break-words pr-10 text-base">{detail.shareName}</Drawer.Heading>
                </Drawer.Header>
                <Drawer.Body className="grid min-h-0 content-start gap-4 overflow-y-auto">
                  {!detail.isOwner && <SellerRequestNotice />}
                  <section className="grid min-w-0 gap-2">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-600">{t("shareMarket.catalog.chooseSeat")}</h3>
                    {detailOffers.map((offer) => (
                      <SeatChoice key={offer.seat.id} offer={offer} selected={offer.seat.id === chosen?.seat.id}
                        onSelect={() => setSelected({ listingId: detail.id, seatId: offer.seat.id })} />
                    ))}
                  </section>
                  <section className="grid min-w-0 gap-2 border-t border-border pt-4">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-600">{t("dashboard.providers")}</h3>
                    <ShareProviderStatusPanel
                      view={marketProviderStatusView(detail, locale, {
                        unknown: t("shareMarket.catalog.providerUnknown"),
                        passthrough: t("shareMarket.modelPassthrough"),
                      })}
                    />
                    {detail.appCapabilities.filter(app => app.available !== false).map(app => {
                      const filters = [
                        app.modelMode === "passthrough" && requestFilterSummary(app.requestFilter, t),
                        app.legacyBlockedModels?.length && requestFilterSummary({ mode: "denylist", models: app.legacyBlockedModels }, t),
                      ].filter(Boolean).join(" · ");
                      return filters ? <p key={app.app} className="break-words text-xs text-slate-600">{app.app} · {filters}</p> : null;
                    })}
                  </section>
                  <details className="min-w-0 border-t border-border pt-3" onToggle={(event) => setShowDiagnostics(event.currentTarget.open)}>
                    <summary className="cursor-pointer rounded text-sm font-semibold focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">{t("shareMarket.catalog.serviceQuality")}</summary>
                    {showDiagnostics ? (
                      <div className="grid min-w-0 gap-3 pt-3">
                        <dl className="grid grid-cols-2 gap-2">
                          <MarketShareCardMetric
                            label={locale.startsWith("zh") ? "近 24 小时成功率" : "24h success"}
                            value={listingSuccessRate(detail, locale) + " · " + (detail.performance.outcomeCount ?? 0)}
                          />
                          <MarketShareCardMetric label="TTFT" value={detail.performance.averageTtftMs == null ? "-" : `${(detail.performance.averageTtftMs / 1_000).toFixed(2)}s`} />
                          <MarketShareCardMetric label="TPS" title={t("shareMarket.catalog.performanceSamples", { ttft: detail.performance.ttftSampleCount, tps: detail.performance.tpsSampleCount })} value={detail.performance.averageTps == null ? "-" : detail.performance.averageTps.toFixed(1)} />
                        </dl>
                        <ShareAvailabilityMetric share={detail} inline />
                        <ShareModelHealthHeatmap shareId={detail.shareId} />
                        <ListingPricingCard listingId={detail.id} />
                      </div>
                    ) : null}
                  </details>
                  <section className="grid min-w-0 gap-2 border-t border-border pt-4">
                    <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-600">{t("shareMarket.catalog.seller")}</h3>
                    <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
                      <span className="break-all text-sm text-slate-700">{detail.ownerEmail}</span>
                      <ViolationBadge count={detail.violations30d} />
                    </span>
                    <Button size="sm" variant="outline" className="h-9 w-fit" onPress={() => void chat.openClientChat(detail.installationId)}>
                      <MessageCircle className="size-4" aria-hidden />{t("marketApproval.openChat")}
                    </Button>
                  </section>
                  {error ? <Alert status="danger">{error}</Alert> : null}
                </Drawer.Body>
                <div className="grid shrink-0 gap-2 border-t border-border bg-white pt-3">
                  {detail.viewerSubscriptionId ? (
                    <Link href={shareMarketTenantHref(detail.viewerSubscriptionId)} className="button button--outline h-9 justify-self-start">{t("shareRent.receipt.open")}</Link>
                  ) : detail.isOwner && onSwitchSelling ? (
                    <Button variant="outline" className="h-9 justify-self-start" onPress={onSwitchSelling}>{t("shareMarket.workspace.selling")}</Button>
                  ) : chosen && chosen.action !== "unavailable" ? (
                    <Button variant="primary" className="h-9 justify-self-start" isDisabled={!!busySeatId} onPress={() => act(detail, chosen)}>
                      {seatActionLabel(chosen, t)}
                    </Button>
                  ) : (
                    <p className="text-xs text-slate-600">{chosen ? rentBlockReason(chosen.seat.rentBlockReason, t) : t("shareMarket.catalog.selectSeatFirst")}</p>
                  )}
                </div>
              </>
            ) : null}
          </Drawer.Dialog>
        </Drawer.Content>
      </Drawer.Backdrop>

      {checkout.dialog}
      <MarketAccessDialog
        open={!!accessTarget}
        product="share"
        ownerEmail={accessTarget?.listing.ownerEmail || ""}
        buyerEmail={session?.user?.email || ""}
        targetKind="share_seat"
        targetId={accessTarget?.seat.id || ""}
        currency={accessTarget?.seat.currency}
        eligibility={accessTarget?.eligibility || { allowed: false, status: "access_required" }}
        onOpenChange={(open) => { if (!open) setAccessTarget(null); }}
        onOpenChat={() => accessTarget ? chat.openClientChat(accessTarget.listing.installationId) : undefined}
        onRequestChanged={onChanged}
      />
    </div>
  );
}

function mineMatches(s: ShareView, query: string) {
  const fields = [
    s.shareName,
    s.subdomain,
    s.ownerEmail,
    s.description,
    s.appType,
    s.upstreamProvider?.providerName,
    s.upstreamProvider?.providerType,
    ...(s.upstreamProvider?.models ?? []),
    ...Object.values(s.appProviders ?? {}).flatMap((rows) =>
      (rows ?? []).flatMap((p) => [p.name, p.providerType, p.subscriptionLevel]),
    ),
    ...Object.values(s.appRuntimes ?? {}).flatMap((r) => [r?.providerName, r?.providerType, ...(r?.models ?? [])]),
  ];
  return fields.join(" ").toLowerCase().includes(query.trim().toLowerCase());
}

function BuyerFilters({
  rentalIds,
  ...props
}: React.ComponentProps<typeof MarketListingFilters> & { rentalIds: Set<string> }) {
  const { data } = useDashboardData();
  const rows = (data?.shares ?? []).filter((s) => rentalIds.has(s.shareId));
  return props.mine?.selected ? (
    <MarketListingFilters
      {...props}
      listings={rows}
      matchingListings={rows.filter((s) => mineMatches(s, props.query))}
      rentableOnly={false}
    />
  ) : (
    <MarketListingFilters {...props} />
  );
}

function RentedShares({ families, query, ids: fallbackIds, model, recent, onChanged }: {
  families: ShareProviderCategory[];
  query: string;
  model: ReturnType<typeof useShareRentals>;
  ids: Set<string>;
  recent: string;
  onChanged: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  const { data, stale, error, refresh } = useDashboardData();
  const rentals = useCatalogRentals();
  const [viewId, setViewId] = React.useState("");
  const [connectId, setConnectId] = React.useState("");
  const ids = model.ready && !model.failed ? new Set(model.active.keys()) : fallbackIds;
  const rank = (id: string) => {
    const lease = model.active.get(id);
    return lease && needsRentalAttention(lease) ? 2 : Number(id === recent);
  };
  const rented = (data?.shares ?? []).filter(share => ids.has(share.shareId));
  const shares = rented.filter(share => listingMatchesFamily(share, families) && mineMatches(share, query))
    .sort((a, b) => rank(b.shareId) - rank(a.shareId));
  const connect = shares.find(share => share.shareId === connectId && canConnectShare(share)) ?? null;
  const view = shares.find(share => share.shareId === viewId) ?? null;
  // An absent snapshot is not evidence that a rented Share is missing.
  const resolving = !error && (!data || stale);
  const waitingForRentals = !ids.size && !model.ready && !model.failed;
  if (!shares.length && (resolving || waitingForRentals)) {
    return <div className={MARKET_SHARE_CARD_GRID_CLASS} role="status" aria-label={t("common.loading")}>
      {Array.from({ length: Math.min(ids.size || 1, 4) }, (_, index) => (
        <div key={index} aria-hidden className="h-56 rounded-xl border border-slate-200 bg-slate-50 motion-safe:animate-pulse" />
      ))}
    </div>;
  }
  return <>
    {error && <Alert status="warning">{t("clientShares.loadError")} <Button variant="outline" onPress={() => void refresh()}>{t("common.retry")}</Button></Alert>}
    {recent && !ids.has(recent) && !resolving && !rentals.loading && !rentals.failed &&
      <p role="status" className="text-sm text-slate-600">{t("onboard.sync")}</p>}
    {!recent && !ids.size && !resolving && model.ready && !model.failed && !rentals.failed && !error && (
      <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">{t("shareMarket.catalog.mineEmpty")}</p>
    )}
    {!resolving && rented.length > 0 && !shares.length && (
      <p role="status" className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">{t("shareMarket.catalog.empty")}</p>
    )}
    {shares.length > 0 && <div className={MARKET_SHARE_CARD_GRID_CLASS}>
      {shares.map(share => {
        const lease = model.active.get(share.shareId);
        return <ShareCard key={share.shareId} standalone highlighted={share.shareId === recent} share={share}
          onOpen={item => setViewId(item.shareId)} onEdit={item => setViewId(item.shareId)}
          onConnect={item => setConnectId(item.shareId)}
          rentalFooter={lease && <div data-no-row-drawer className="grid min-w-0 gap-2.5 border-t border-slate-200 pt-2.5">
            <MaintenanceLine plan={lease.maintenance} />
            <RentalQuotaPanel shareId={share.shareId} lease={lease} preloadManage={rentals.preload} onManage={() => rentals.open({ shareId: share.shareId, subscriptionId: lease.id })} />
            <div className="flex min-w-0 items-center justify-between gap-2">
              <div className="grid min-w-0 gap-0.5 text-[11px] leading-4 text-slate-600">
                <span className="text-xs font-semibold tabular-nums text-slate-900">{rentalPrice(lease, locale, t)}</span>
                {needsRentalAttention(lease)
                  ? <span className="font-medium text-amber-800">{t(subscriptionStatusKey(lease.status) ?? "shareMarket.unavailable")}</span>
                  : <span>{rentalTermText(lease, locale, t)}</span>}
              </div>
              <Button size="sm" variant="outline" className="h-9 shrink-0" {...preloadOnIntent(rentals.preload)} onPress={() => rentals.open({ shareId: share.shareId, subscriptionId: lease.id })}>
                <Settings2 className="size-3.5" aria-hidden />{t("onboard.manage")}
              </Button>
            </div>
          </div>} />;
      })}
    </div>}
    {!resolving && <>
      {[...model.active.values()].filter(lease => !rented.some(s => s.shareId === lease.shareId)
        && !rentals.entries.some(item => item.shareId === lease.shareId)).map(lease =>
        <div key={lease.id} className="flex flex-wrap items-center gap-3 rounded-lg border border-input p-3 text-sm">
          <MaintenanceLine plan={lease.maintenance} />
          <span className="min-w-0 flex-1 break-all">{lease.subdomain || lease.shareId} · {t(subscriptionStatusKey(lease.status) ?? "shareMarket.unavailable")}</span>
          <Button size="sm" variant="outline" {...preloadOnIntent(rentals.preload)} onPress={() => rentals.open({ shareId: lease.shareId, subscriptionId: lease.id })}>{t("onboard.manage")}</Button>
        </div>)}
      <ClientShareRecoveryCards rentalsOnly knownShareIds={rented.map(share => share.shareId)} />
    </>}
    <ShareEditDialog share={view} onClose={() => setViewId("")} onSaved={async () => { await refresh(); await onChanged(); }} />
    <ShareConnectDialog share={connect} open={!!connect} onOpenChange={open => { if (!open) setConnectId(""); }} />
  </>;
}
