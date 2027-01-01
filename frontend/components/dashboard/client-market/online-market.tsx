"use client";
import { MaintenancePanel } from "@/components/market/maintenance";
import { useLoginContextKey } from "@/lib/use-login-context";
import { useRentedWorkspaces } from "./use-rented-workspaces";
import { useClientConsole } from "../client-console";
import { workspaceStep, workspaceWindow } from "@/lib/client-workspace";
import type { ClientRentalSummary } from "@/lib/client-rentals";
import { ClientRentalHistory } from "./rental-records";
import { RentedWorkspaces, useWorkspaceConnect } from "./my-rentals";
import { DashboardDataProvider } from "../dashboard-data";
import type { DashboardClient } from "@/lib/types";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { Alert, Button, toast } from "@heroui/react";
import { CatalogRefreshButton, MarketRefreshButton } from "../market-refresh-button";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useClientTerminationWorkspace } from "@/components/market/use-client-termination-workspace";
import { MarketHeader } from "@/components/market/market-header";
import { MarketNetwork } from "@/components/market/guide/market-network";
import type { AccountNotice as AccountNoticeComponent } from "@/components/market/account-notice";
import { signInTarget } from "@/components/market/personal-link";
import { useWords } from "@/components/market/token/common";
import { publicPages } from "@/lib/public-pages";
import { ApiError } from "@/lib/api";
import { getCurrentClientSellerInventory } from "@/lib/client-seller-summary";
import { useSellerStart } from "@/components/market/seller-start";
import {
  getOnlineListings,
  getOwnedOnlineListings,
  onlineMarketError,
  type OnlineListing,
  type OnlineSellerItem,
  type SellerRentalRecord,
} from "@/lib/online-client-market";
import { lazyModule } from "@/components/common/lazy-module";
import { replaceCurrentSearch } from "@/lib/url-search";
import { useCatalogMinePreference, useMarketTabPreference } from "@/lib/use-market-tab-preference";
import type { CheckoutStatus } from "./client-checkout";
import { clientOrderKey, readPending } from "@/lib/client-checkout";
import { ClientCheckout, ClientTerminationDialog, LazySellerWorkspace } from "./lazy-dialogs";
import { useOpenMarkets } from "./rental-account";
import { clientMarketWorkspaceFromQuery, requestRentalLogin, type ClientMarketWorkspace } from "./host-utils";
import type { ClientRentalAuditPanel as ClientRentalAuditPanelComponent } from "./rental-audit-panel";
import { BuyersWaiting } from "@/components/market/alerts/demand";
import { ShopCatalog } from "./shop-catalog";

type AccountNoticeProps = React.ComponentProps<typeof AccountNoticeComponent>;
type AuditProps = React.ComponentProps<typeof ClientRentalAuditPanelComponent>;
const [LazyAccountNotice] = lazyModule<AccountNoticeProps>(async () => (await import("@/components/market/account-notice")).AccountNotice, { quiet: true });
const [LazyRentalAuditPanel] = lazyModule<AuditProps>(async () => (await import("./rental-audit-panel")).ClientRentalAuditPanel);

const noClients = new Map<string, DashboardClient>();
const LISTING_POLL_MS = 15_000;

type SellerInventory = { listings: OnlineListing[]; items: OnlineSellerItem[]; rentalRecord?: SellerRentalRecord };

function ClientMarketHeader({ authed, hideSignIn, canManage, view, show }: {
  authed: boolean;
  hideSignIn?: boolean;
  canManage?: boolean;
  view: ClientMarketWorkspace;
  show: (view: ClientMarketWorkspace) => void;
}) {
  const { t } = useLocaleText();
  const w = useWords();
  const page = publicPages["/client-market/"];
  const intro = {
    catalog: w(page.zhDescription, page.description),
    selling: w("把闲置的在线 Client 租给别人，价格自己定。", "Rent your idle online Clients to others at your own price."),
    manage: w("每一笔租用的状态、资金和争议。", "The status, money and disputes of every rental."),
  };
  return (
    <MarketHeader<ClientMarketWorkspace>
      title={w(page.zhName, page.name)}
      intro={intro[view]}
      view={view}
      items={[
        { id: "catalog", label: t("market.tab.catalog") },
        { id: "selling", label: t("market.tab.selling") },
        ...(canManage ? [{ id: "manage" as const, label: t("market.tab.manage") }] : []),
      ]}
      show={(next) => next !== view && show(next)}
      signIn={authed || hideSignIn || view === "selling" ? undefined : w("登录后租用或挂售", "Sign in to rent or sell")}
    />
  );
}

export function OnlineClientMarket() {
  const { session, loading } = useAuth();
  const opening = useSearchParams();
  const { remembered, remember, hydrated } = useMarketTabPreference("client");
  const actor = session?.authenticated ? session.user?.id : undefined;
  const login = useLoginContextKey();
  const [pageActor, setPageActor] = React.useState(actor);
  React.useEffect(() => {
    if (loading || pageActor === actor) return;
    if (pageActor && new URLSearchParams(window.location.search).has("terminationId")) {
      replaceCurrentSearch((params) => params.delete("terminationId"));
    }
    setPageActor(actor);
  }, [actor, loading, pageActor]);
  if (loading || !hydrated || pageActor !== actor) return (
    <ClientMarketHeader
      hideSignIn
      authed={false}
      view={clientMarketWorkspaceFromQuery(opening.get("view"), opening.get("tab"))}
      show={() => {}}
    />
  );
  return (
    <OnlineMarketView
      key={JSON.stringify([actor, login])}
      actor={actor}
      canAudit={!!actor && session?.canAuditClientMarket === true}
      rememberedWorkspace={remembered === "audit" ? "manage" : remembered}
      rememberWorkspace={(next) => remember(next === "manage" ? "audit" : next)}
    />
  );
}

function OnlineMarketView({
  actor,
  canAudit,
  rememberedWorkspace,
  rememberWorkspace,
}: {
  actor?: string;
  canAudit: boolean;
  rememberedWorkspace: ClientMarketWorkspace | null;
  rememberWorkspace: (next: ClientMarketWorkspace) => void;
}) {
  const { locale, t } = useLocaleText();
  // Text can arrive after the page opened; that must not load the listings again.
  const text = React.useRef(t);
  text.current = t;
  const clientAlertNames = React.useMemo(() => {
    const regions = new Intl.DisplayNames([locale], { type: "region" });
    return { countryName: (code: string) => (/^[A-Z]{2}$/.test(code) ? regions.of(code) || code : code) };
  }, [locale]);
  const incomingQuery = useSearchParams().toString();
  const [query, setQuery] = React.useState(() =>
    typeof window === "undefined" ? incomingQuery : window.location.search.slice(1),
  );
  React.useEffect(() => {
    const sync = () => setQuery(window.location.search.slice(1));
    sync();
    window.addEventListener("popstate", sync);
    window.navigation?.addEventListener("currententrychange", sync);
    return () => {
      window.removeEventListener("popstate", sync);
      window.navigation?.removeEventListener("currententrychange", sync);
    };
  }, [incomingQuery]);
  const params = new URLSearchParams(query);
  const authenticated = Boolean(actor);
  const [rentalsPaused, setRentalsPaused] = React.useState(false);
  const [catalog, setCatalog] = React.useState<OnlineListing[] | null>(null);
  const [inventory, setInventory] = React.useState<SellerInventory | null>(null);
  const [reloadVersion, setReloadVersion] = React.useState(0);
  const [loadError, setLoadError] = React.useState<{ view: ClientMarketWorkspace; message: string } | null>(null);
  const [loadingView, setLoadingView] = React.useState<ClientMarketWorkspace | null>(null);
  const [auditRevision, setAuditRevision] = React.useState(0);
  const reload = React.useCallback(() => setReloadVersion((version) => version + 1), []);

  const explicitBrowse = ["provider", "focus", "country", "continent", "q", "rentable"].some(key => params.has(key));
  const explicitDestination = explicitBrowse || ["view", "scope", "tab", "add", "installation", "terminationId"].some(key => params.has(key));
  const signInFor = !authenticated && signInTarget("client", params);
  const requested = signInFor ? "catalog" : explicitDestination
    ? clientMarketWorkspaceFromQuery(params.get("view"), params.get("tab"))
    : rememberedWorkspace ?? "catalog";
  const view = requested === "manage" && !canAudit ? "catalog" : requested;
  const providerId = params.get("provider");
  const focusId = params.get("focus");
  const addOpen = params.get("add") === "1";
  const terminationId = authenticated ? params.get("terminationId") : null;
  const updateSearch = React.useCallback((update: (params: URLSearchParams) => void) => {
    replaceCurrentSearch((next) => {
      next.set("view", view);
      update(next);
      setQuery(next.toString());
    });
  }, [view]);

  const onAddOpen = () => updateSearch((next) => next.set("add", "1"));
  const { guide } = useSellerStart("client", {
    enabled: view === "selling",
    version: reloadVersion,
    hasListings: !!inventory?.items.length,
    onList: onAddOpen,
  });
  const showInventory = view === "selling" && authenticated && (!guide || addOpen);

  React.useEffect(() => {
    if (view !== "catalog" && view !== "selling") return;
    const controller = new AbortController();
    let busy = false;
    let timer: number | undefined;

    async function read() {
      if (controller.signal.aborted || busy || document.visibilityState !== "visible") return;
      window.clearTimeout(timer);
      busy = true;
      setLoadingView(view);
      try {
        if (!showInventory) {
          const page = await getOnlineListings(controller.signal);
          if (controller.signal.aborted) return;
          setRentalsPaused(page.rentalsPaused);
          if (view === "catalog") setCatalog(page.listings);
        } else {
          const [owned, seller] = await Promise.all([
            getOwnedOnlineListings(controller.signal),
            getCurrentClientSellerInventory({ signal: controller.signal }),
          ]);
          if (controller.signal.aborted) return;
          setRentalsPaused(owned.rentalsPaused);
          setInventory({ listings: owned.listings, ...seller });
        }
        if (!controller.signal.aborted) setLoadError(null);
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403)) {
          if (view === "selling") setInventory(null);
          else setCatalog(null);
        }
        setLoadError({ view, message: onlineMarketError(cause, text.current) });
      } finally {
        busy = false;
        if (!controller.signal.aborted) {
          setLoadingView(null);
          if (document.visibilityState === "visible") timer = window.setTimeout(read, LISTING_POLL_MS);
        }
      }
    }

    void read();
    document.addEventListener("visibilitychange", read);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", read);
    };
  }, [reloadVersion, view, showInventory]);

  const terminationWork = useClientTerminationWorkspace(view === "manage" ? undefined : actor);
  const terminations = React.useMemo(
    () => new Map(terminationWork.workspace?.hosts.map((host) => [host.hostId, host])),
    [terminationWork.workspace],
  );
  const openTermination = React.useCallback((id: string) => updateSearch((next) => next.set("terminationId", id)), [updateSearch]);
  const closeTermination = () => updateSearch((next) => next.delete("terminationId"));

  const sellerFocus = React.useRef<string | null>(null);
  React.useEffect(() => {
    if (view !== "selling" || !focusId) {
      sellerFocus.current = null;
      return;
    }
    if (focusId === sellerFocus.current) return;
    const card = document.getElementById(`market-client-${focusId}`);
    if (card) {
      sellerFocus.current = focusId;
      card.focus();
    }
  }, [focusId, inventory, view]);

  function selectWorkspace(next: ClientMarketWorkspace) {
    rememberWorkspace(next);
    updateSearch((search) => {
      search.set("view", next);
      for (const key of ["tab", "provider", "focus", "add", "installation", "recordId", "section", "scope", "terminationId"]) search.delete(key);
    });
  }

  const [rememberedMine, rememberMine] = useCatalogMinePreference("client", actor);
  const mine = authenticated && view === "catalog" && (params.has("scope")
    ? params.get("scope") === "mine"
    : !explicitBrowse && rememberedMine);
  const [recent, setRecent] = React.useState("");
  const addAccountFor = React.useRef("");
  const { openConsole } = useClientConsole();
  const rentals = useRentedWorkspaces(authenticated && view === "catalog", mine, noClients, reloadVersion);
  const recentLease = rentals.rows.find(row => row.leaseId === recent);
  const recentState = recentLease?.state;
  React.useEffect(() => {
    if (!mine || !recent) addAccountFor.current = "";
    if (!recentLease || addAccountFor.current !== recentLease.leaseId ||
        workspaceStep(recentLease, !!recentLease.consoleUnreachable) !== "add") return;
    addAccountFor.current = "";
    openConsole(workspaceWindow(recentLease, true));
  }, [mine, recent, recentLease, openConsole]);
  React.useEffect(() => {
    if (!recent || recentState === "starting") return;
    const timer = setTimeout(() => setRecent(""), 8000);
    return () => clearTimeout(timer);
  }, [recent, recentState]);
  const rentedIds = new Set(rentals.rows.map(lease => lease.installationId));
  const [index, setIndex] = React.useState<ClientRentalSummary[]>();
  // The workspace API keeps leases during cleanup. Personal history already
  // includes those records from the instant service ends.
  const currentRows = rentals.rows.filter(row => !["ending", "cleaning", "released"].includes(row.state));
  const live = new Set(currentRows.map(row => row.leaseId));
  const missing = rentals.loading ? [] : (index ?? [])
    .filter(row => !row.installationId || !live.has(row.installationId))
    .sort((a, b) => Number(a.attention === "none") - Number(b.attention === "none"));
  const available = (catalog ?? []).filter(listing => !rentedIds.has(listing.installationId));
  const selectCatalogScope = (selected: boolean) => {
    rememberWorkspace("catalog");
    rememberMine(selected);
  };
  const showMine = () => {
    selectCatalogScope(true);
    updateSearch(next => {
      next.set("view", "catalog");
      next.set("scope", "mine");
      next.delete("focus");
      next.delete("tab");
    });
    reload();
  };
  const markets = useOpenMarkets(view === "catalog");
  const [request, setRequest] = React.useState<{ listing?: OnlineListing }>();
  const [checkout, setCheckout] = React.useState<CheckoutStatus>({ busy: false, requestedAccess: new Set() });
  const loginRequest = React.useRef<AbortController | null>(null);
  React.useEffect(() => {
    if (readPending(clientOrderKey(actor))) setRequest(current => current ?? {});
    return () => loginRequest.current?.abort();
  }, [actor]);
  function rent(listing: OnlineListing) {
    if (rentalsPaused && listing.buyerAction !== "request_access") return;
    if (authenticated) setRequest({ listing });
    else {
      loginRequest.current?.abort();
      loginRequest.current = requestRentalLogin(listing.installationId, updateSearch);
    }
  }
  const checkoutOptions = {
    rentalsPaused,
    listings: available,
    authenticated,
    catalog: { markets, updateSearch, onAddAccount: (id: string) => { addAccountFor.current = id; } },
    onReceipt: (id: string, state?: string) => {
      toast.success(t(state === "starting" ? "clientMarket.mine.orderOpening" : "clientMarket.mine.ordered"));
      setRecent(id);
      showMine();
    },
    onOfferChanged: reload,
  };
  const shopListings = available
    .filter(listing => !providerId || listing.providerId === providerId)
    .map(listing => checkout.requestedAccess.has(listing.installationId)
      ? { ...listing, buyerAction: "request_access" as const, buyerBlockReason: "approval_pending" as const }
      : listing);
  const viewError = loadError?.view === view ? loadError.message : "";

  return (
    <section className="grid min-w-0 gap-5" aria-label={t("online.supply")}>
      <ClientMarketHeader authed={authenticated} hideSignIn={!!signInFor} canManage={canAudit} view={view} show={selectWorkspace} />
      {rentalsPaused && (view === "selling" || (view === "catalog" && !mine)) && (
        <Alert status="warning">{t(view === "selling" ? "market.rentalsPausedSeller" : "market.rentalsPaused")}</Alert>
      )}
      {signInFor && <LazyAccountNotice signIn={signInFor} />}
      {request && <ClientCheckout {...checkoutOptions} request={request} onStatus={setCheckout} showBanner={view !== "manage"} />}
      {viewError ? (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
          {viewError}
          <Button size="sm" variant="ghost" className="h-9" onPress={reload}>{t("common.retry")}</Button>
        </div>
      ) : null}
      {view === "manage" ? (
        <LazyRentalAuditPanel onTerminationOpen={openTermination} revision={auditRevision} />
      ) : view === "selling" ? (
        <div className="grid min-w-0 gap-4">
          {!showInventory && guide}
          <BuyersWaiting market="client" version={reloadVersion} names={clientAlertNames} />
          {authenticated && <MaintenancePanel />}
          {showInventory && (inventory || !viewError) && <LazySellerWorkspace
            listings={inventory?.listings ?? []}
            items={inventory?.items ?? []}
            record={inventory?.rentalRecord}
            loaded={inventory !== null}
            addOpen={addOpen}
            initialInstallation={params.get("installation")}
            refreshButton={<MarketRefreshButton busy={loadingView === view} onRefresh={reload} />}
            onAddOpen={onAddOpen}
            onAddClose={() => updateSearch((next) => {
              next.delete("add");
              next.delete("installation");
            })}
            onChanged={reload}
            revision={reloadVersion}
            terminations={terminations}
            onTerminationOpen={openTermination}
          />}
        </div>
      ) : mine || catalog || !viewError ? (
        <DashboardDataProvider enabled={mine}>
          <ShopCatalog
            refreshButton={<CatalogRefreshButton busy={loadingView === view} onRefresh={reload} />}
            reload={reload}
            markets={markets}
            mine={authenticated ? {
              selected: mine, count: currentRows.length + missing.length, select: showMine,
              empty: !recent && !rentals.loading && !rentals.failed && !currentRows.length && !missing.length && (!mine || !!index),
              interrupted: currentRows.some(row => row.outage?.startedAt != null),
              leave: () => selectCatalogScope(false),
              content: <>
                <MarketWorkspaces model={{ ...rentals, rows: currentRows }} recent={recent} missing={missing} index={index} onChanged={reload} />
                <ClientRentalHistory revision={reloadVersion} onChanged={reload} onTerminationOpen={openTermination} onIndex={setIndex} />
              </>,
            } : undefined}
            listings={shopListings}
            loaded={mine || (catalog !== null && (!authenticated || !rentals.loading))}
            authenticated={authenticated}
            rentalsPaused={rentalsPaused}
            busy={checkout.busy}
            onRent={rent}
            terminations={terminations}
            onTerminationOpen={openTermination}
            focusId={focusId}
            searchParams={params}
            updateSearch={updateSearch}
            providerNotice={providerId ? (
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-lg bg-muted px-3 py-1.5 text-sm">
                <span>{t("providers.marketFilter.client")}</span>
                <Button size="sm" variant="ghost" className="h-9" onPress={() => updateSearch((next) => next.delete("provider"))}>
                  {t("providers.marketFilter.clear")}
                </Button>
              </div>
            ) : null}
          />
          {!mine && !viewError && catalog?.length === 0 && <MarketNetwork market="client" />}
        </DashboardDataProvider>
      ) : null}
      {view !== "manage" && terminationWork.error ? (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-xs text-danger">
          {t("clientTermination.workspaceUnavailable")}
          <Button size="sm" variant="ghost" className="h-9" onPress={() => void terminationWork.refresh(true)}>{t("common.retry")}</Button>
        </div>
      ) : null}
      {terminationId ? <ClientTerminationDialog terminationId={terminationId} onClose={closeTermination} onChanged={() => {
        reload();
        setAuditRevision((version) => version + 1);
        if (view !== "manage") void terminationWork.refresh(true);
      }} /> : null}
    </section>
  );
}

function MarketWorkspaces({ model, recent, missing, index, onChanged }: {
  missing: ClientRentalSummary[];
  index?: ClientRentalSummary[];
  onChanged: () => void;
  model: ReturnType<typeof useRentedWorkspaces>;
  recent: string;
}) {
  const { t } = useLocaleText();
  const { clients, shares, connect, dialog } = useWorkspaceConnect(model.rows);
  const attention = new Set(index?.filter(row => row.attention !== "none").map(row => row.installationId));
  const rank = (id: string) => attention.has(id) ? 2 : Number(id === recent);
  const rows = model.rows.slice().sort((a, b) => rank(b.leaseId) - rank(a.leaseId));
  const empty = !rows.length && !missing.length && !model.loading && !model.failed && !!index;
  return <>
    <RentedWorkspaces market={{ missing, index, onChanged }} model={{ ...model, rows, highlight: recent }} clients={clients}
      shares={shares} connect={connect} />
    {empty && <p role="status" className="rounded-md border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-600">
      {t(recent ? "common.loading" : "clientMarket.mine.none")}
    </p>}
    {dialog}
  </>;
}
