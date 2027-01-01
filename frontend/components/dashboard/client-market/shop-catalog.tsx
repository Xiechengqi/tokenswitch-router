"use client";

import { PublicItemList } from "@/components/market/public-item-list";
import * as React from "react";
import { Button, toast } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MarketPagination } from "@/components/dashboard/share-market/market-pagination";
import { ClientTerminationHostAction } from "@/components/market/client-termination-host-action";
import type { ClientTerminationHostSummary } from "@/lib/client-termination";
import type { OnlineListing } from "@/lib/online-client-market";
import { usePersistentState } from "@/lib/use-persistent-state";
import { AI_SERVICES, hasAiReach, matchesAiReach } from "@/lib/client-ai-reach";
import { RentalMarketLinks, type OpenMarkets } from "./rental-account";
import {
  aggregateOnlineShopCountries,
  clearRentalQuery,
  matchesShopQuery,
  onlineListingCatalogVisible,
  onlineListingInStock,
  SHOP_BROWSE_KEY,
  SHOP_CONTINENTS,
  SHOP_PAGE_SIZE,
  SHOP_SORTS,
  SHOP_UNKNOWN_COUNTRY,
  shopContinentForCountry,
  shopCountryKey,
  type ShopContinent,
  sortShopCountries,
  sortShopListings,
  type ShopSort,
  type UpdateCatalogSearch,
} from "./host-utils";
import {
  useRegionName,
  ClientOfferAction,
  ClientOfferCard,
  ClientShopFilters,
  ONLINE_CLIENT_CARD_GRID_CLASS,
} from "./online-shop";
import { ClientDetailDrawer } from "./lazy-dialogs";
import { CompactSelect } from "@/components/common/compact-select";
import { AlertButton } from "@/components/market/alerts/alert-button";
import { MyAlerts } from "@/components/market/alerts/my-alerts";
import { useMarketAlerts } from "@/components/market/alerts/use-market-alerts";

function parseCountry(value: string | null | undefined) {
  const code = value?.trim().toUpperCase() ?? "";
  return code.toLowerCase() === SHOP_UNKNOWN_COUNTRY ? SHOP_UNKNOWN_COUNTRY : /^[A-Z]{2}$/.test(code) ? code : "";
}

function parseContinent(value: string | null | undefined): ShopContinent | undefined {
  return SHOP_CONTINENTS.find((continent) => continent === value);
}

export function ShopCatalog({
  refreshButton,
  reload,
  markets,
  mine,
  listings,
  loaded,
  authenticated,
  busy,
  rentalsPaused,
  onRent,
  terminations,
  onTerminationOpen,
  providerNotice,
  focusId,
  searchParams,
  updateSearch,
}: {
  refreshButton: React.ReactNode;
  /** Reloads the catalog from the server; the in-stock answer uses it. */
  reload: () => void;
  markets: OpenMarkets;
  mine?: { selected: boolean; count: number; empty: boolean; interrupted?: boolean; select: () => void; leave: () => void; content: React.ReactNode };
  listings: OnlineListing[];
  loaded: boolean;
  authenticated: boolean;
  busy: boolean;
  rentalsPaused: boolean;
  onRent: (listing: OnlineListing) => void;
  terminations: ReadonlyMap<string, ClientTerminationHostSummary>;
  onTerminationOpen: (id: string) => void;
  providerNotice?: React.ReactNode;
  focusId: string | null;
  searchParams: URLSearchParams;
  updateSearch: UpdateCatalogSearch;
}) {
  const { t } = useLocaleText();
  const alerts = useMarketAlerts("client", { onAvailable: reload });
  const countryName = useRegionName();
  const [browse, setBrowse] = usePersistentState<{ country: string; continent?: string; rentableOnly: boolean; sort?: ShopSort }>(SHOP_BROWSE_KEY, {
    country: "",
    continent: "all",
    rentableOnly: true,
  });
  const explicitBrowse = Boolean(searchParams.get("provider") || focusId || searchParams.has("country") || searchParams.has("continent"));
  const country = parseCountry(searchParams.get("country")) || (explicitBrowse ? "" : parseCountry(browse.country));
  const continentOf = (code: string) => shopContinentForCountry(code === SHOP_UNKNOWN_COUNTRY ? "" : code);
  const continent = country ? continentOf(country)
    : parseContinent(searchParams.get("continent")) || (explicitBrowse ? "all" : parseContinent(browse.continent)) || "all";
  const query = searchParams.get("q") ?? "";
  const sort = SHOP_SORTS.find((value) => value === browse.sort) ?? "stability";
  const [page, setPage] = React.useState(1);
  const [selectedId, setSelectedId] = React.useState<string | null>(focusId);
  const explicitRentable = searchParams.get("rentable");
  const rentableOnly = explicitRentable === "1" || (explicitRentable !== "0" && !searchParams.has("provider") && browse.rentableOnly !== false);
  const services = listings.some(item => item.state === "listed" && hasAiReach(item.aiReach)) ? AI_SERVICES : [];
  const required = services.filter(({ key }) => searchParams.get(key) === "1").map(({ key }) => key);
  const serviceFilter = required.join(",");
  const listed = listings.filter((item) => item.state === "listed" && matchesShopQuery(item, query, countryName));
  const pool = listed.filter((item) => (!rentableOnly || onlineListingCatalogVisible(item)) && matchesAiReach(item.aiReach, required));
  const inRegion = (item: OnlineListing) =>
    (continent === "all" || continentOf(shopCountryKey(item.country)) === continent) && (!country || shopCountryKey(item.country) === country);
  const cards = sortShopCountries(aggregateOnlineShopCountries(pool), (code) =>
    /^[A-Z]{2}$/.test(code) ? countryName(code) : "￿",
  );
  const visible = sortShopListings(pool.filter(inRegion), sort);
  const canShowMore = (rentableOnly || !!serviceFilter) && listed.some(inRegion);
  const pages = Math.max(1, Math.ceil(visible.length / SHOP_PAGE_SIZE));
  const current = Math.min(page, pages);
  const shown = visible.slice((current - 1) * SHOP_PAGE_SIZE, current * SHOP_PAGE_SIZE);
  const selected = selectedId ? listings.find((item) => item.installationId === selectedId && item.state === "listed") ?? null : null;
  const alertCriteria: Record<string, unknown> = country === SHOP_UNKNOWN_COUNTRY
    ? { continent: "other" }
    : country ? { country } : continent !== "all" ? { continent } : {};
  // A machine this buyer has already asked for is not "nothing to rent": its card says who is next.
  const rentableInView = visible.some((item) => onlineListingInStock(item) || item.buyerBlockReason === "approval_pending");
  const emptyContinents = React.useMemo(() => {
    const rentable = new Set(
      listings
        .filter((item) => item.state === "listed" && onlineListingInStock(item))
        .map((item) => continentOf(shopCountryKey(item.country))),
    );
    return SHOP_CONTINENTS.filter(
      (value): value is Exclude<ShopContinent, "all"> => value !== "all" && !rentable.has(value),
    );
    // continentOf is a fixed mapping; only the stock itself changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [listings]);
  const [waitRegion, setWaitRegion] = React.useState("");
  const chosenRegion = emptyContinents.find((value) => value === waitRegion) ?? emptyContinents[0];
  const waitRow = emptyContinents.length && chosenRegion ? (
    <div className="flex flex-wrap items-center gap-2">
      <span className="text-sm text-muted-foreground">{t("clientMarket.shop.otherRegionPrompt")}</span>
      <CompactSelect
        ariaLabel={t("clientMarket.shop.continentLabel")}
        value={chosenRegion}
        onChange={setWaitRegion}
        triggerClassName="h-9 min-w-32 border-input"
        options={emptyContinents.map((value) => ({ value, label: t(`clientMarket.shop.continent.${value}`) }))}
      />
      <AlertButton market="client" criteria={{ continent: chosenRegion }} alerts={alerts} />
    </div>
  ) : null;
  React.useEffect(() => setPage(1), [continent, country, query, rentableOnly, serviceFilter, sort]);
  React.useEffect(() => setSelectedId(focusId), [focusId]);
  // Sign-in and top-up both return to the same listing, without opening the drawer.
  const reopen = searchParams.get("rent") === "1" && authenticated ? focusId : null;
  const consumed = React.useRef<string | null>(null);
  React.useEffect(() => {
    if (!reopen) { consumed.current = null; return; }
    if (!loaded || consumed.current === reopen) return;
    consumed.current = reopen;
    const listing = listings.find(item => item.installationId === reopen && item.state === "listed");
    updateSearch(clearRentalQuery);
    setSelectedId(null);
    if (listing && onlineListingInStock(listing)) onRent(listing);
    else toast.warning(t("clientRentals.rentUnavailable"));
  }, [reopen, loaded, listings, updateSearch, onRent, t]);

  const rentDisabled = (listing: OnlineListing) => busy || (rentalsPaused && listing.buyerAction !== "request_access");
  const selectCountry = (code: string) => {
    const next = parseCountry(code);
    setBrowse((value) => ({ ...value, country: next, continent: next ? continentOf(next) : continent }));
    updateSearch((params) => {
      if (next) {
        params.set("country", next);
        params.delete("continent");
      } else {
        params.delete("country");
        params.set("continent", continent);
      }
    });
  };
  const selectContinent = (next: ShopContinent) => {
    mine?.leave();
    setBrowse((value) => ({ ...value, country: "", continent: next }));
    updateSearch((params) => {
      params.delete("scope");
      params.delete("recordId");
      params.delete("section");
      params.delete("country");
      params.set("continent", next);
    });
  };
  const changeQuery = (next: string) => {
    updateSearch((params) => {
      if (next) params.set("q", next);
      else params.delete("q");
    });
  };
  const changeRentable = (enabled: boolean, showAll = false) => {
    setBrowse((value) => ({ ...value, rentableOnly: enabled }));
    updateSearch((params) => {
      params.set("rentable", enabled ? "1" : "0");
      if (showAll) AI_SERVICES.forEach(({ key }) => params.delete(key));
    });
  };
  const closeDetails = () => {
    setSelectedId(null);
    if (focusId) updateSearch((params) => params.delete("focus"));
  };
  if (!loaded) return <p role="status" className="py-10 text-center text-sm text-muted-foreground">{t("common.loading")}</p>;
  return (
    <div className="grid min-w-0 gap-4">
      {!authenticated && !mine?.selected && <PublicItemList names={shown.map(row => row.title?.trim() || row.label)} />}
      {!mine?.selected && providerNotice}
      {(!mine || mine.empty) && (markets.token || markets.share) && (
        <p className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-sm leading-5 text-slate-700">
          <span>{t("clientMarket.shop.noAccount")}</span>
          <RentalMarketLinks markets={markets} />
        </p>
      )}
      <ClientShopFilters
        refreshButton={
          <span className="flex items-center gap-2">
            <MyAlerts market="client" alerts={alerts} names={{ countryName }} />
            {refreshButton}
          </span>
        }
        mine={mine}
        cards={cards}
        continent={continent}
        onContinent={selectContinent}
        country={country}
        onCountry={selectCountry}
        query={query}
        onQuery={changeQuery}
        toggles={[{
          pressed: rentableOnly,
          label: t("clientMarket.shop.onlyRentable"),
          onClick: () => changeRentable(!rentableOnly),
        }, ...services.map(({ key, name }) => ({
          pressed: required.includes(key),
          label: t("clientMarket.ai.filter", { service: name }),
          onClick: () => updateSearch(params => required.includes(key) ? params.delete(key) : params.set(key, "1")),
        }))]}
        sort={sort}
        onSort={(next) => setBrowse((value) => ({ ...value, sort: next }))}
      />
      {mine?.selected ? mine.content : <>
      {focusId && !reopen && !selected ? <p role="status" className="text-sm text-muted-foreground">{t("clientMarket.shop.focusUnavailable")}</p> : null}
      {shown.length === 0 ? (
        <div className="grid justify-items-center gap-2 rounded-xl border border-dashed border-border px-4 py-12 text-center text-sm text-muted-foreground">
          <p>
            {t(
              serviceFilter ? "clientMarket.ai.empty"
                : canShowMore ? "clientMarket.shop.rentableEmpty"
                : query.trim() || country || continent !== "all"
                ? "clientMarket.shop.noHosts"
                : "clientMarket.shop.noRegions",
            )}
          </p>
          {!query.trim() && !serviceFilter ? (
            <div className="grid justify-items-center gap-2">
              <AlertButton
                market="client"
                criteria={alertCriteria}
                alerts={alerts}
              />
            </div>
          ) : null}
          {waitRow}
          {canShowMore ? (
            <Button size="sm" variant="outline" className="h-9" onPress={() => changeRentable(false, true)}>
              {t("clientMarket.shop.showAll")}
            </Button>
          ) : query || country || continent !== "all" ? (
            <Button size="sm" variant="outline" className="h-9" onPress={() => {
              setBrowse((value) => ({ ...value, country: "", continent: "all" }));
              updateSearch((params) => {
                params.set("continent", "all");
                params.delete("country");
                params.delete("q");
                AI_SERVICES.forEach(({ key }) => params.delete(key));
              });
            }}>{t("common.reset")}</Button>
          ) : null}
        </div>
      ) : (
        <section
          className="grid gap-3"
          aria-label={country ? t("clientMarket.shop.hostListLabel", { name: countryName(country) }) : t("clientMarket.shop.cardGrid")}
        >
          {!rentableInView && !query.trim() ? (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border border-dashed border-border px-4 py-3">
              <p className="min-w-0 flex-1 text-sm text-muted-foreground">{t("clientMarket.shop.noneRentableInView")}</p>
              <AlertButton market="client" criteria={alertCriteria} alerts={alerts} />
            </div>
          ) : null}
          <p className="text-xs font-semibold uppercase tracking-wide text-slate-500">
            {t("clientMarket.shop.resultCount", { count: visible.length })}
          </p>
          <div className={ONLINE_CLIENT_CARD_GRID_CLASS}>
            {shown.map((listing) => (
              <ClientOfferCard
                key={listing.installationId}
                listing={listing}
                authenticated={authenticated}
                busy={rentDisabled(listing)}
                onRent={() => onRent(listing)}
                onOpen={() => setSelectedId(listing.installationId)}
                extra={<ClientTerminationHostAction summary={terminations.get(listing.installationId)} onOpen={onTerminationOpen} />}
              />
            ))}
          </div>
          <MarketPagination page={current} pageCount={pages} onPageChange={setPage} />
          {waitRow}
        </section>
      )}
      {!reopen && selected && <ClientDetailDrawer
        listing={selected}
        shareOpen={markets.share}
        onClose={closeDetails}
        action={<ClientOfferAction listing={selected} authenticated={authenticated} busy={rentDisabled(selected)} onRent={() => {
          closeDetails();
          onRent(selected);
        }} />}
      />}
      </>}
    </div>
  );
}
