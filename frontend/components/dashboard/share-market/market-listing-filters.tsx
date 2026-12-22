"use client";

import type { ReactNode } from "react";
import { CircleDot, Search, X } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ShareMarketCatalog, ShareMarketListing, ShareProviderCategory } from "@/lib/types";
import { cn } from "@/lib/utils";
import { PROVIDER_CATEGORY_ORDER, providerCategoryIdentity, providerCategoryLabel } from "@/lib/provider-presentation";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import {
  MARKET_CATALOG_SORTS,
  listingFamilyTabs,
  type MarketCatalogSort,
} from "@/components/dashboard/share-market/buyer-catalog-utils";
import { CatalogOwnerMultiSelect } from "@/components/dashboard/share-market/catalog-owner-multi-select";

function filterButton(selected: boolean) {
  return cn(
    "inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
    selected ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
  );
}

export function MarketListingFilters({
  listings,
  directory,
  matchingListings = listings,
  families,
  query,
  owners = [],
  ownerOptions = [],
  onFamiliesChange,
  onQueryChange,
  onOwnersChange,
  mine,
  leading,
  trailing,
  refreshButton,
  rentableOnly = false,
  onRentableOnlyChange,
  sort,
  onSortChange,
  providerRanking = false,
}: {
  directory?: ShareMarketCatalog["directory"];
  listings: Pick<ShareMarketListing, "providerIdentity">[];
  matchingListings?: Pick<ShareMarketListing, "providerIdentity">[];
  /** Selected provider families; empty shows every family. */
  families: ShareProviderCategory[];
  query: string;
  owners?: string[];
  ownerOptions?: Array<{ value: string; label: string; rented?: boolean }>;
  onFamiliesChange: (families: ShareProviderCategory[]) => void;
  onQueryChange: (query: string) => void;
  onOwnersChange?: (owners: string[]) => void;
  mine?: { selected: boolean; count: number; select: () => void; all: () => void };
  leading?: ReactNode;
  trailing?: ReactNode;
  refreshButton?: ReactNode;
  rentableOnly?: boolean;
  onRentableOnlyChange?: (rentable: boolean) => void;
  sort?: MarketCatalogSort;
  onSortChange?: (sort: MarketCatalogSort) => void;
  providerRanking?: boolean;
}) {
  const { t, locale } = useLocaleText();
  const counts = directory?.families ?? Object.fromEntries(
    listingFamilyTabs(listings, matchingListings).map(({ value, count }) => [value, count]),
  );
  // Keep a selected filter removable when switching to a scope with no matching Shares.
  const familyTabs = PROVIDER_CATEGORY_ORDER
    .filter(value => Object.hasOwn(counts, value) || families.includes(value))
    .map(value => ({ value, count: counts[value] ?? 0 }));
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      {leading}
      {refreshButton || mine || familyTabs.length || families.length ? (
        <div className={cn("flex min-w-0 flex-1 items-center gap-1 overflow-x-auto", refreshButton ? "order-first basis-[calc(100%-2.75rem)] lg:basis-auto" : "basis-full sm:basis-auto")} role="group" aria-label={t("shareMarket.catalog.familyFilter")}>
          {mine && <button type="button" aria-pressed={mine.selected} className={filterButton(mine.selected)} onClick={mine.select}>
            {t("dashboard.mine")} <span className="tabular-nums">{mine.count}</span>
          </button>}
          <button type="button" aria-pressed={!mine?.selected && (!!mine || !families.length)} className={filterButton(!mine?.selected && (!!mine || !families.length))} onClick={() => mine ? mine.all() : onFamiliesChange([])}>
            {t("shareMarket.catalog.all")}
            {!mine?.selected && <span className="tabular-nums">{directory?.beforeFamily ?? matchingListings.length}</span>}
          </button>
          {familyTabs.map(({ value, count }) => {
            const selected = families.includes(value);
            const label = t(rentableOnly ? "shareMarket.catalog.familyRentableHint" : "shareMarket.catalog.familyCountHint", { family: providerCategoryLabel(value, locale), count });
            return (
              <button type="button" key={value} aria-pressed={selected} aria-label={label} title={label}
                className={filterButton(selected)}
                onClick={() => onFamiliesChange(selected ? families.filter((item) => item !== value)
                  : [...families, value])}>
                <ShareProviderLogo provider={{ providerIdentity: providerCategoryIdentity(value, locale) }} size={16} />
                <span className="tabular-nums">{count}</span>
              </button>
            );
          })}
        </div>
      ) : null}
      {!mine?.selected && <>
      {onRentableOnlyChange ? (
        <button type="button" aria-pressed={rentableOnly} className={filterButton(rentableOnly)} onClick={() => onRentableOnlyChange(!rentableOnly)}>
          <CircleDot className="size-3.5" aria-hidden />
          {t("shareMarket.catalog.onlyRentable")}
        </button>
      ) : null}
      {onSortChange && sort ? (
        <CompactSelect
          value={sort}
          onChange={(value) => onSortChange(value as MarketCatalogSort)}
          ariaLabel={t("shareMarket.catalog.sort")}
          className="shrink-0"
          triggerClassName="min-w-[9.5rem] pr-2"
          options={MARKET_CATALOG_SORTS.map((value) => ({
            value,
            label: t(value === "recommended" && !providerRanking ? "shareMarket.catalog.sort.latest" : `shareMarket.catalog.sort.${value}`),
          }))}
        />
      ) : null}
      {onOwnersChange ? (
        <CatalogOwnerMultiSelect
          className="w-44 shrink-0 grow sm:grow-0"
          values={owners}
          options={ownerOptions}
          onChange={onOwnersChange}
          allLabel={t("shareMarket.catalog.ownerAll")}
          searchLabel={t("shareMarket.catalog.ownerSearch")}
          emptyLabel={t("shareMarket.catalog.ownerEmpty")}
          moreLabel={(count) => t("shareMarket.catalog.ownerMore", { count })}
          rentedLabel={t("shareMarket.catalog.ownerRented")}
          clearLabel={t("common.reset")}
          ariaLabel={t("shareMarket.catalog.ownerFilter")}
        />
      ) : null}
      </>}
      <label className="flex h-9 w-44 shrink-0 grow items-center gap-1.5 rounded-md border border-input bg-white px-2.5 text-sm focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring sm:grow-0">
        <Search className="size-3.5 shrink-0 text-slate-500" aria-hidden />
        <input
          aria-label={t("shareMarket.catalog.searchCompact")}
          value={query}
          onChange={(event) => onQueryChange(event.target.value)}
          className="min-w-0 flex-1 bg-transparent text-xs outline-none"
          placeholder={t("shareMarket.catalog.searchCompact")}
        />
        {query ? (
          <button type="button" aria-label={t("common.reset")} onClick={() => onQueryChange("")}
            className="rounded focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            <X className="size-3.5 text-slate-500" aria-hidden />
          </button>
        ) : null}
      </label>
      {refreshButton && <div className="order-first ml-auto shrink-0 lg:order-last">{refreshButton}</div>}
      {trailing ? <div className="shrink-0">{trailing}</div> : null}
    </div>
  );
}
