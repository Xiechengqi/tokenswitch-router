import { useBuddyCreditClock } from "@/lib/use-buddy-credit-clock";
import { MarketProviderLogos } from "@/components/dashboard/share-market/market-share-identity";
import { modelRoutingShareCompactLine } from "@/lib/model-routing";
import { routingShareDetails } from "@/lib/model-routing-view";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import type { ModelRoutingApp, UserModelRoutingShare } from "@/lib/types";
import { cn } from "@/lib/utils";

export type RoutingShareSummaryProps = {
  share?: UserModelRoutingShare;
  shareId: string;
  app: ModelRoutingApp;
  /** Recorded attempts carry their own model, independent of today's policy. */
  showModels?: boolean;
  locale: AppLocale;
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
};

const DOT_TONES = {
  healthy: "bg-emerald-500",
  degraded: "bg-amber-500",
  unavailable: "bg-red-500",
  unknown: "bg-sky-400",
} as const;

/** Keep each dot with the preceding text and let the warning wrap from the left edge. */
export function RoutingShareLine({ account, details, fixed, warn, className }: {
  account: string; details?: string; fixed?: string | null; warn?: boolean; className?: string;
}) {
  if (!account && !details && !fixed) return null;
  const separator = "\u00a0· ";
  return (
    <span className={cn("block min-w-0 text-xs whitespace-normal text-slate-500 [overflow-wrap:anywhere]", className)}>
      {/* Clip the trailing dot first so the account can use the entire line. */}
      {account ? <span className="inline-block max-w-full overflow-hidden align-bottom whitespace-pre">
        <span className="inline-block max-w-full truncate align-bottom text-slate-700">{account}</span>
        {details || fixed ? " · " : null}
      </span> : null}
      {details && (fixed ? details.replaceAll(" · ", separator) : <span className="inline-block max-w-full truncate align-bottom">{details}</span>)}
      {fixed ? <span className={cn(warn && "text-amber-700")}>{details ? separator : null}{fixed}</span> : null}
    </span>
  );
}

/** The second line shows the account, provider and models. The native tooltip
 * includes the full identity, quota and health details. */
export function RoutingShareSummary({ share, shareId, app, showModels = true, locale, t }: RoutingShareSummaryProps) {
  const { capability, view, account, provider } = routingShareDetails(share, app, locale, t);
  useBuddyCreditClock([capability?.quota]);
  const label = share?.subdomain || share?.shareName || shareId;
  if (!share || !view) {
    return (
      <span className="grid min-w-0 gap-0.5 text-left">
        <strong className="min-w-0 truncate font-mono text-[13px] font-medium text-muted-foreground line-through decoration-slate-300" title={label}>{label}</strong>
        <span className="truncate text-xs text-red-600">{t("modelHub.targetUnavailable")}</span>
      </span>
    );
  }
  const compact = showModels ? modelRoutingShareCompactLine(share, app, t("dashboard.modelPolicyPassthrough"), t) : provider;
  const status = t(share.isOnline ? "common.online" : "common.offline");
  // panelTitle keeps the observed protocol: Share health may come from another App.
  const tooltip = [label, view.primaryLine, view.identityLine, showModels && view.modelsLine,
    [view.healthLabel, view.panelTitle].filter(Boolean).join(" — ")]
    .filter(line => line && line !== "-").join("\n");
  const tone = share.isOnline ? DOT_TONES[view.healthState || "unknown"] : "bg-slate-300";
  return (
    <span className="grid min-w-0 gap-0.5 text-left" title={tooltip}>
      <span className="flex min-w-0 items-center gap-2">
        <MarketProviderLogos source={share} size={16} />
        <strong className="min-w-0 truncate font-mono text-[13px] font-medium text-foreground">{label}</strong>
        <span className="inline-flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground">
          <span className={cn("model-route-dot", tone, share.isOnline && view.healthState === "healthy" && "model-route-dot-live")} aria-hidden />
          {status}
        </span>
      </span>
      <RoutingShareLine account={account} details={compact || view.healthLabel} className="pl-6" />
    </span>
  );
}
