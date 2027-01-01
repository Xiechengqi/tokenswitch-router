"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import type { DashboardResponse } from "@/lib/types";
import { cn, formatNumber } from "@/lib/utils";

function countDistinctCountries(data: DashboardResponse | null) {
  if (data?.map?.countries?.length) return data.map.countries.length;
  const set = new Set<string>();
  if (data?.map?.server?.countryCode) set.add(data.map.server.countryCode);
  return set.size;
}

export function StatsStrip({
  data,
  myInFlight,
  className,
}: {
  data: DashboardResponse | null;
  /** Counts only the viewer's running requests; `null` while they load. Omit for the Router-wide count. */
  myInFlight?: number | null;
  className?: string;
}) {
  const { t } = useLocaleText();
  const mine = myInFlight !== undefined;
  const shares = data?.stats?.activeShares || 0;
  const inFlight = mine ? myInFlight : data?.stats?.totalActiveRequests || 0;

  return (
    <div
      className={cn("flex flex-wrap items-center gap-2 text-xs text-muted-foreground select-text", className)}
      aria-label={t("dashboard.overview")}
    >
      <span title={t("nav.clientsTitle")}>
        <strong className="text-foreground">{formatNumber(data?.stats?.clients || 0)}</strong> {t("nav.clients")}
      </span>
      <span className="opacity-40">·</span>
      <span title={t("nav.countriesTitle")}>
        <strong className="text-foreground">{formatNumber(countDistinctCountries(data))}</strong> {t("nav.countries")}
      </span>
      <span className="opacity-40">·</span>
      <span title={t("nav.enabledSharesTitle")}>
        <strong className="text-foreground">{formatNumber(shares)}</strong> {t(shares === 1 ? "nav.enabledShare" : "nav.enabledShares")}
      </span>
      <span className="opacity-40">·</span>
      <span title={t(mine ? "nav.myInFlightTitle" : "nav.inFlightTitle")}>
        <strong className="text-foreground">{inFlight == null ? "–" : formatNumber(inFlight)}</strong> {t(mine ? "nav.myInFlight" : "nav.inFlight")}
      </span>
    </div>
  );
}
