import { cn } from "@/lib/utils";
import { forecastText } from "@/lib/account-forecast";
import { shareCardHref } from "@/lib/dashboard-nav";
import { shareEnabledApps, SHARE_APP_LABELS } from "@/lib/share-app";
import type { ShareView, ShareMarketProviderHealthState } from "@/lib/types";

export type ShareProviderStatusPanelView = {
  primaryLine: string;
  identityLine: string;
  modelsLine: string;
  primaryTitle?: string;
  identityTitle?: string;
  modelsTitle?: string;
  panelTitle?: string;
  primaryMonospace?: boolean;
  showFullQuota?: boolean;
  toneClassName: string;
  /** Machine-readable tone for compact renderers that show a dot, not the panel. */
  healthState?: "healthy" | "degraded" | "unavailable" | "unknown";
  healthLabel?: string;
};

export function marketProviderHealthTone(
  state: ShareMarketProviderHealthState,
) {
  if (state === "unavailable") {
    return "border-red-200 bg-red-50 text-red-700";
  }
  if (state === "degraded") {
    return "border-amber-200 bg-amber-50 text-amber-700";
  }
  if (state === "healthy") {
    return "border-emerald-200 bg-emerald-50 text-emerald-700";
  }
  return "border-slate-200 bg-slate-50 text-slate-600";
}

export function ShareProviderStatusPanel({
  view,
  className,
  wrapPrimaryLine = false,
  as: Tag = "div",
}: {
  view: ShareProviderStatusPanelView;
  className?: string;
  wrapPrimaryLine?: boolean;
  as?: "div" | "span";
}) {
  return (
    <Tag
      className={cn(
        "grid min-h-[4.125rem] min-w-0 content-center gap-1 rounded-md border px-2 py-1.5 text-[11px]",
        view.toneClassName,
        className,
      )}
      title={view.panelTitle}
    >
      <span
        className={cn(
          "min-w-0 font-semibold leading-4",
          view.showFullQuota ? "whitespace-pre-line text-balance break-words [word-break:keep-all]"
            : wrapPrimaryLine ? "line-clamp-2 whitespace-pre-line break-words" : "truncate",
          view.primaryMonospace && "font-mono text-[10px]",
        )}
        title={view.primaryTitle || view.primaryLine}
      >
        {view.primaryLine}
      </span>
      {view.identityLine && <span
        className="min-w-0 truncate opacity-80"
        title={view.identityTitle || view.identityLine}
      >
        {view.identityLine}
      </span>}
      <span
        className="min-w-0 truncate opacity-80"
        title={view.modelsTitle || view.modelsLine}
      >
        {view.modelsLine}
      </span>
      {view.healthLabel ? <span className="min-w-0 whitespace-pre-line break-words text-[10px] font-medium" title={view.panelTitle}>{view.healthLabel}</span> : null}
    </Tag>
  );
}

export function ShareAccountForecast({ share, locale, onEdit }: {
  share: ShareView; locale: string; onEdit: () => void;
}) {
  if (!share.accountForecasts?.length) return null;
  const apps = shareEnabledApps(share);
  const editable = share.canManage && share.canEditSettings !== false && share.activeEdit?.status !== "pending";
  return (
    <div className="text-xs leading-relaxed text-amber-800">
      {share.accountForecasts.map(f => (
        <span className="[&:not(:last-of-type)]:block" key={f.apps.join()}>
          {apps.length > f.apps.length && `${f.apps.map(a => SHARE_APP_LABELS[a]).join(" / ")} · `}
          {forecastText(f, locale)}
        </span>
      ))}
      {editable && (
        <a href={shareCardHref(share.shareId)} data-no-row-drawer
          className="ml-1 inline-block rounded-sm font-medium underline underline-offset-2 hover:text-amber-950 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onClick={event => { event.preventDefault(); event.stopPropagation(); onEdit(); }}>
          {locale.startsWith("zh") ? "调整每人的限额" : "Adjust per-user limits"}
        </a>
      )}
    </div>
  );
}
