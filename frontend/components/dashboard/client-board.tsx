"use client";
import { workspaceIntent, workspaceRequested } from "@/lib/client-workspace";
import { RentedWorkspaces } from "./client-market/my-rentals";
import { useRentedWorkspaces } from "./client-market/use-rented-workspaces";

import { Button, Card, toast } from "@heroui/react";
import { ChevronDown, Copy, LayoutGrid, ListFilter, MessageCircle, Plus, Search, Server, Star, X } from "lucide-react";
import * as React from "react";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { connectRequested, readConnectIntent } from "@/lib/share-onboarding";
import { useRentalConnect } from "./use-rental-connect";
import { useDashboardData } from "./dashboard-data";
import { canConnectShare } from "@/lib/share-onboarding";
import { preloadOnIntent } from "@/components/common/lazy-module";
import { ShareConnectDialog, preloadShareConnect } from "./lazy-share-connect";
import { EmptyBlock } from "./empty-block";
import {
  BoardDrawers, ClientLogsDialog, ClientSubdomainChangeDialog, InstallGuideDialog, ShareEditDialog,
  ReservedAddressesDialog, preloadDrawers, preloadInstall, preloadReserved, preloadShareEdit,
} from "./lazy-board";
import { ShareCard } from "@/components/dashboard/share-card";
import { ShareBuyingHint, ShareOfferRow } from "./share-offer-row";
import { marketStock, type GuideShareOffer } from "@/components/market/guide/compare";
import type { useMarketGuide } from "@/components/market/guide/use-market-guide";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import {
  BOARD_VIEWS,
  boardProviderTabs,
  boardShareOffers,
  boardViewFrom,
  showShareBuyingHint,
  groupSharesByClient,
  matchesProviders,
  providerSelectionFrom,
  personalClients,
  rentableFirst,
  shareBoardState,
  shareInStatusTab,
  type BoardView,
} from "@/components/dashboard/board-share-view";
import { PendingClients } from "./pending-clients";
import { ClientConsoleButton, ClientOpsMenu } from "@/components/dashboard/client-ops-menu";
import { policyClientForShare } from "./client-ops";
import { ClientProcessBadge } from "@/components/dashboard/client-process-ops";
import { clientOfflineDeadline, clientOperationalSummary, OperationalDiagnosis, operationalReasonLabel, operationalStateLabel, shareIsEnabled, shareOperationalSummary, summarizeShareAvailability, useStableOperationalRanks } from "@/components/dashboard/operational-status";
import { FocusBar } from "./focus-bar";
import { useDashboardFocus } from "@/components/dashboard/dashboard-focus";
import { useDashboardViewState } from "@/components/dashboard/dashboard-view-state";
import { useOperationVerification } from "@/components/dashboard/operation-verification";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  clientOwnerEmail,
  clientPlatformLabel,
  clientTunnelDisplayUrl,
  drawerDialogClassName,
  formatAgeDaysOrHours,
  clientRunningDurationLabel,
  clientRunningDurationMs,
  clientTotalTokensLabel,
  clientTotalTokensUsed,
  shareApiParts,
  sortClients,
} from "@/components/dashboard/share-dashboard-utils";
import type { DashboardClient, DashboardPendingClient, ShareView } from "@/lib/types";
import { cn, formatDateTime, formatRelativeTime, preferredScrollBehavior } from "@/lib/utils";
import { usePersistentState } from "@/lib/use-persistent-state";
import { CompactSelect } from "@/components/common/compact-select";
import { CompactRegionMultiSelect } from "@/components/common/compact-region-multi-select";
import { useClientChat } from "@/components/chat/client-chat";
import { useAuth } from "@/components/auth/auth-provider";
import { buildClientInstallCommand, buildClientUninstallCommand } from "@/lib/client-install";

import { ClientRentalButton } from "@/components/dashboard/client-rental-button";
import { clientRentalMode } from "@/lib/client-rental-mode";
import { gatewayAddRouteHref, shareLimitsTarget } from "@/lib/dashboard-nav";
import { getShareMarketCatalog } from "@/lib/api";
import { listingIdleCount } from "./share-market/seat-availability";
import { ClientLinkButton } from "@/components/dashboard/client-link-button";
import { useShareFavorites } from "@/components/dashboard/use-share-favorites";
import { useModelRoutingController } from "@/components/dashboard/model-hub-controller";
import {
  clientListTabFromQuery,
  listViewerShares,
  modelRouteDeepLinkShareId,
  replaceClientListTabQuery,
  windowHasMineClientListTab,
  windowSearchString,
  type ClientListTab,
} from "@/lib/model-routing";

function sortShares(shares: ShareView[]) {
  return [...shares].sort((left, right) => {
    return (
      (Date.parse(left.createdAt) || 0) - (Date.parse(right.createdAt) || 0) ||
      (left.subdomain || left.shareName || left.shareId).localeCompare(
        right.subdomain || right.shareName || right.shareId,
        undefined,
        { sensitivity: "base" },
      )
    );
  });
}

/** The board's sort applied to a flat Share list; ties keep the incoming order. */
function sortShareList(shares: ShareView[], sortOrder: string) {
  const order = new Map(shares.map((share, index) => [share.shareId, index]));
  const byOrder = (left: ShareView, right: ShareView) => (order.get(left.shareId) || 0) - (order.get(right.shareId) || 0);
  return [...shares].sort((left, right) => {
    if (sortOrder === "name") {
      const leftName = left.subdomain || left.shareName || left.shareId;
      const rightName = right.subdomain || right.shareName || right.shareId;
      return leftName.localeCompare(rightName, undefined, { sensitivity: "base" });
    }
    if (sortOrder === "recent" || sortOrder === "running") {
      return (Date.parse(right.createdAt) || 0) - (Date.parse(left.createdAt) || 0);
    }
    if (sortOrder === "tokens") {
      return (right.tokensUsed || 0) - (left.tokensUsed || 0) || byOrder(left, right);
    }
    if (sortOrder === "issues") {
      return Number(shareBoardState(left) === "online") - Number(shareBoardState(right) === "online") || byOrder(left, right);
    }
    return byOrder(left, right);
  });
}

const CLIENT_EXPANDED_STORAGE_KEY = "tokenswitch_router_client_expanded_v2";

function normalizeEmail(value?: string) {
  return value?.trim().toLowerCase() || "";
}

function includesQuery(values: Array<string | undefined>, query: string) {
  return values.some((value) => String(value || "").toLocaleLowerCase().includes(query));
}

function clientRegionLabel(installation: DashboardClient["installation"]) {
  return installation.countryCode || installation.region || "-";
}

function clientRegionIpTitle(installation: DashboardClient["installation"]) {
  return installation.publicIp ? `IP: ${installation.publicIp}` : undefined;
}

function shouldToggleClientHeader(
  event: React.MouseEvent<HTMLElement>,
  pointerDown: { x: number; y: number } | null,
) {
  const target = event.target;
  if (!(target instanceof Element) || !event.currentTarget.contains(target)) return false;
  if (target.closest("a,button,input,textarea,select,[role='button'],[data-no-row-drawer]")) return false;

  if (pointerDown) {
    const deltaX = Math.abs(event.clientX - pointerDown.x);
    const deltaY = Math.abs(event.clientY - pointerDown.y);
    if (deltaX > 4 || deltaY > 4) return false;
    // A selection left in a label shouldn't swallow a repeat click in a grid gap.
    if (deltaX === 0 && deltaY === 0 && !target.closest(".select-text")) return true;
  }

  const selection = window.getSelection();
  return (
    !selection ||
    selection.isCollapsed ||
    !selection.containsNode(event.currentTarget, true) ||
    !selection.toString().trim()
  );
}

function ClientHeaderInlineButton({
  onClick,
  children,
  ...props
}: React.ComponentPropsWithoutRef<"button">) {
  return (
    <button
      {...props}
      type="button"
      data-no-row-drawer
      onClick={(event) => {
        event.stopPropagation();
        onClick?.(event);
      }}
    >
      {children}
    </button>
  );
}

function ReservedClientAddresses() {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  return <>
    <Button size="sm" variant="outline" className="shrink-0 text-xs" {...preloadOnIntent(preloadReserved)} onPress={() => setOpen(true)}>{t("lifecycle.reserved")}</Button>
    {open && <ReservedAddressesDialog setOpen={setOpen} />}
  </>;
}

function ClientDetailsButton({ onOpen }: { onOpen: () => void }) {
  const { t } = useLocaleText();
  return (
    <ClientHeaderInlineButton
      aria-label={t("dashboard.details")}
      {...preloadOnIntent(preloadDrawers)}
      onClick={onOpen}
      className="inline-flex h-6 shrink-0 items-center rounded-full border border-slate-200 bg-white px-2.5 text-[11px] font-medium text-slate-700 transition-colors hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30"
    >
      {t("dashboard.details")}
    </ClientHeaderInlineButton>
  );
}

/** The card's small pill actions, such as the rental button. */
const CLIENT_PILL_BUTTON_CLASS =
  "inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-slate-200 bg-white px-2.5 text-[11px] font-medium text-slate-700 transition-colors hover:border-slate-300 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30 disabled:cursor-wait";

function ClientChatButton({ client }: { client: DashboardClient }) {
  const { t } = useLocaleText();
  const { openChat, unreadByInstallation } = useClientChat();
  const unread = unreadByInstallation.get(client.installation.id) || 0;
  if (!client.chatAvailable) return null;
  return (
    <ClientHeaderInlineButton
      aria-label={t("dashboard.chat")}
      onClick={() => void openChat(client.installation.id)}
      className="relative inline-flex h-6 shrink-0 items-center gap-1 rounded-full border border-blue-200 bg-blue-50 px-2.5 text-[11px] font-medium text-blue-700 transition-colors hover:border-blue-300 hover:bg-blue-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30"
    >
      <MessageCircle className="h-3 w-3" />
      <span>{t("dashboard.chat")}</span>
      {unread > 0 ? (
        <span className="absolute -right-1 -top-1 inline-flex min-h-4 min-w-4 items-center justify-center rounded-full bg-red-500 px-1 text-[10px] font-semibold text-white">
          {unread > 99 ? "99+" : unread}
        </span>
      ) : null}
    </ClientHeaderInlineButton>
  );
}

function clientMatchesQuery(client: DashboardClient, query: string) {
  return includesQuery([
    client.installation.id,
    client.installation.ownerEmail,
    client.installation.countryCode,
    client.installation.region,
    client.installation.platform,
    client.installation.appVersion,
    client.clientTunnel?.subdomain,
    client.clientTunnel?.tunnelUrl,
    client.clientTunnel?.ownerEmail,
  ], query);
}

function shareMatchesQuery(share: ShareView, query: string) {
  const runtimes = Object.values(share.appRuntimes || {});
  const providers = Object.values(share.appProviders || {}).flat();
  return includesQuery([
    share.shareName,
    share.shareId,
    share.subdomain,
    share.ownerEmail,
    share.appType,
    share.providerId,
    share.description,
    ...Object.keys(share.bindings || {}),
    ...Object.values(share.bindings || {}),
    ...runtimes.flatMap((runtime) => [
      runtime?.providerName,
      runtime?.providerType,
      runtime?.kind,
    ]),
    ...providers.flatMap((provider) => [
      provider?.name,
      provider?.providerType,
      provider?.kind,
    ]),
  ], query);
}

const ShareScroller = React.memo(function ShareScroller({
  shares,
  offers,
  buyingHint,
  totalCount = shares.length,
  onOpenShare,
  onEditShare,
  onConnectShare,
}: {
  shares: ShareView[];
  offers: ReadonlyMap<string, GuideShareOffer>;
  buyingHint?: React.ReactNode;
  totalCount?: number;
  onOpenShare: (share: ShareView) => void;
  onEditShare: (share: ShareView, focusLimits?: boolean) => void;
  onConnectShare: (share: ShareView) => void;
}) {
  const { t } = useLocaleText();
  if (!shares.length) return <EmptyBlock>{t("dashboard.noLinkedShares")}</EmptyBlock>;

  const { enabledCount, availableCount, issueCount, degradedCount } = summarizeShareAvailability(shares);
  const disabledCount = shares.length - enabledCount;

  // Delegate on the grid so the shared Share card stays independent of board dialogs.
  function preloadCard(event: React.SyntheticEvent) {
    const target = event.target;
    if (!(target instanceof Element) || !target.closest("[data-share-id]")) return;
    const button = target.closest("button");
    if (button?.hasAttribute("data-connect-share")) preloadShareConnect();
    else if (button?.matches("[data-no-row-drawer][aria-label]:not([data-no-card-open],[data-favorite-share])")) preloadShareEdit();
    else if (!target.closest("button,a,[data-no-row-drawer]")) preloadDrawers();
  }

  return (
    <div className="grid min-w-0 gap-3 rounded-lg bg-slate-50/80 p-3">
      <div className="flex items-center justify-between gap-4">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
          <span className="font-semibold text-foreground">{t("dashboard.shares")}</span>
          <span>{shares.length === totalCount ? shares.length : `${shares.length}/${totalCount}`}</span>
          <span aria-hidden>·</span>
          {enabledCount > 0 ? (
            <>
              <span className="text-emerald-700">{t("dashboard.service")}: {availableCount}/{enabledCount} {t("dashboard.working")}</span>
              {issueCount > 0 ? <><span aria-hidden>·</span><span className="text-rose-700">{issueCount} {t("dashboard.notWorking")}</span></> : null}
              <span aria-hidden>·</span>
              <span className={degradedCount > 0 ? "text-amber-700" : undefined}>
                {t("dashboard.operationalQuality")}: {degradedCount > 0 ? t("dashboard.warningCount", { count: degradedCount }) : t("dashboard.noWarnings")}
              </span>
            </>
          ) : (
            <span>{t("dashboard.noEnabledShares")}</span>
          )}
          {disabledCount > 0 ? <span>{disabledCount} {t("common.disabled")}</span> : null}
        </div>
      </div>
      {buyingHint}
        <div className="grid min-w-0 grid-cols-2 gap-3 md:grid-cols-3 xl:grid-cols-4" aria-label={t("dashboard.shares")}
          onPointerOver={preloadCard} onFocus={preloadCard} onPointerDown={preloadCard}>
          {shares.map((share) => (
            <ShareCard
              key={share.shareId}
              share={share}
              offer={offers.get(share.shareId)}
              onOpen={onOpenShare}
              onEdit={onEditShare}
              onConnect={onConnectShare}
            />
          ))}
        </div>
    </div>
  );
});

function ClientCard({
  client,
  shares,
  offers,
  summaryShares,
  onOpenClient,
  onOpenShare,
  onEditShare,
  onConnectShare,
  expanded,
  onToggleExpanded,
  onOpenSubdomainChange,
  onOpenLogs,
}: {
  client: DashboardClient;
  shares: ShareView[];
  offers: ReadonlyMap<string, GuideShareOffer>;
  summaryShares?: ShareView[];
  onOpenClient: (client: DashboardClient) => void;
  onOpenShare: (share: ShareView) => void;
  onEditShare: (share: ShareView, focusLimits?: boolean) => void;
  onConnectShare: (share: ShareView) => void;
  expanded: boolean;
  onToggleExpanded?: () => void;
  onOpenSubdomainChange?: () => void;
  onOpenLogs?: () => void;
}) {
  const { locale, t } = useLocaleText();
  const owner = clientOwnerEmail(client);
  const {session}=useAuth();
  const allShares = summaryShares || shares;
  const onlineRate = client.onlineRate24h || 0;
  const onlineTitle = t("dashboard.uptimeObservation", { healthy: onlineRate.toFixed(1), observed: client.observedMinutes24h || 0, coverage: (client.observationCoverage24h || 0).toFixed(1) });
  const summary = clientOperationalSummary(client, allShares);
  const state = summary.state;
  const shareAvailability = summarizeShareAvailability(allShares);
  const { enabledCount: enabledShareCount, availableCount, issueCount, routeOnlineCount, degradedCount } = shareAvailability;
  const sharesMetricTitle = enabledShareCount
    ? t("dashboard.sharesWorkingDetail", {
        working: availableCount,
        issues: issueCount,
        total: enabledShareCount,
        routeOnline: routeOnlineCount,
        warnings: degradedCount,
      })
    : t("dashboard.noEnabledShares");
  const sharesMetricValue = enabledShareCount
    ? `${availableCount}/${enabledShareCount} ${t("dashboard.working")}`
    : t("dashboard.noEnabledShares");
  const sharesMetricTone = !enabledShareCount ? "default" : issueCount ? "danger" : degradedCount ? "warning" : "success";
  const subdomain = client.clientTunnel?.subdomain || "";
  const hasSubdomain = Boolean(subdomain.trim());
  const clientIp = client.installation.publicIp?.trim();
  const identity = hasSubdomain ? subdomain : client.installation.id;
  const clientUrl = clientTunnelDisplayUrl(client.clientTunnel?.tunnelUrl);
  const sharesPanelId = `dashboard-client-${client.installation.id}-shares`;
  const versionLabel = clientPlatformLabel(client);
  const rental = client.rental;
  const rentalMode = clientRentalMode(client, session?.authenticated ? session.user?.email : null);
  // Only whoever manages the Client now: its tenant while rented, else its
  // owner. The drawer lists both.
  const manager = rental
    ? { role: t("dashboard.renter"), email: rental.tenantEmail || t("clientMarket.shop.rentedOut") }
    : owner && owner !== "-"
      ? { role: t("dashboard.owner"), email: owner }
      : null;
  const deadline = clientOfflineDeadline(client);
  const borderTone = state === "offline" ? "border-l-rose-500" : state === "reconnecting" ? "border-l-sky-500" : state === "degraded" ? "border-l-amber-400" : "border-l-slate-200";
  const headerPointerDownRef = React.useRef<{ x: number; y: number } | null>(null);

  const handleHeaderPointerDown = React.useCallback(
    (event: React.PointerEvent<HTMLElement>) => {
      headerPointerDownRef.current = { x: event.clientX, y: event.clientY };
    },
    [],
  );

  const handleHeaderClick = React.useCallback(
    (event: React.MouseEvent<HTMLElement>) => {
      const pointerDown = headerPointerDownRef.current;
      headerPointerDownRef.current = null;
      if (onToggleExpanded && shouldToggleClientHeader(event, pointerDown)) onToggleExpanded();
    },
    [onToggleExpanded],
  );

  return (
    <Card
      id={`dashboard-client-${client.installation.id}`}
      className={`min-w-0 max-w-full overflow-hidden rounded-lg border border-l-[3px] bg-white p-0 shadow-sm transition-[border-color,box-shadow] ${borderTone}`}
    >
      <Card.Content className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-3 p-3.5">
        <div
          className={`grid min-h-16 select-none grid-cols-[minmax(0,1fr)_auto] items-start gap-3 rounded-md px-1.5 py-1 transition-colors xl:grid-cols-[minmax(280px,1.1fr)_minmax(0,2.4fr)_auto] xl:items-center xl:gap-6 ${onToggleExpanded ? "cursor-pointer touch-manipulation hover:bg-primary/[0.03]" : ""}`}
          onPointerDown={handleHeaderPointerDown}
          onClick={handleHeaderClick}
        >
          <div className="grid min-w-0 gap-1.5">
            <div className="flex min-w-0 items-center gap-2">
              <span
                className={`h-2 w-2 shrink-0 rounded-full ${state === "offline" ? "bg-rose-500" : state === "reconnecting" ? "bg-sky-500" : state === "degraded" ? "bg-amber-400" : "bg-emerald-500"}`}
                title={operationalStateLabel(state, t)}
                aria-label={operationalStateLabel(state, t)}
              />
              <strong className="min-w-0 select-text truncate text-sm font-semibold text-foreground" title={identity}>
                {identity}
              </strong>
              {clientUrl ? <ClientLinkButton url={clientUrl} /> : null}
              <ClientDetailsButton onOpen={() => onOpenClient(client)} />
              {summary.primaryReason ? (
                <span
                  className={`min-w-0 select-text truncate text-[11px] font-medium ${state === "offline" ? "text-rose-700" : state === "reconnecting" ? "text-sky-700" : "text-amber-700"}`}
                  title={operationalReasonLabel(summary.primaryReason, t)}
                >
                  {operationalReasonLabel(summary.primaryReason, t)}
                </span>
              ) : null}
              <ClientProcessBadge operation={client.processOperation} />
              {/* The managing email shares the name row to keep the card short. The
                  span takes only the space left over (basis 0), so it truncates
                  before the name or the status reason; the title has it in full. */}
              {manager ? (
                <span className="min-w-0 flex-1 basis-0 select-text truncate text-xs text-muted-foreground" title={`${manager.role} ${manager.email}`}>
                  {manager.email}
                </span>
              ) : null}
            </div>
            <div className="flex min-w-0 flex-wrap items-center gap-2 pl-4">
              {/* Ops (logs, terminal, upgrade, subdomain switch…) and the console
                  are for the owner and the tenant; logs also for Router staff.
                  Chat stays public. */}
              <ClientOpsMenu key={client.rental?.controlId || client.installation.id} client={client} onOpenSubdomainChange={onOpenSubdomainChange} onOpenLogs={onOpenLogs} />
              <ClientConsoleButton client={client} />
              <ClientChatButton client={client} />
              {/* Listing starts from "Add" in the Client market; the card manages,
                  rents or shows the rental of an already listed Client in place. */}
              {rentalMode ? (
                <ClientRentalButton client={client} mode={rentalMode} name={identity} className={CLIENT_PILL_BUTTON_CLASS} />
              ) : null}
            </div>
          </div>

          <div
            className={`order-3 col-span-2 grid min-w-0 grid-cols-2 gap-3 sm:grid-cols-4 xl:order-none xl:col-span-1 ${deadline ? "xl:grid-cols-8" : "xl:grid-cols-7"}`}
          >
            <Metric
              label={t("dashboard.region")}
              value={clientRegionLabel(client.installation)}
              title={clientRegionIpTitle(client.installation)}
              actionLabel={clientIp ? t("dashboard.copyClientIp", { ip: clientIp }) : undefined}
              onValueClick={
                clientIp
                  ? () => {
                      void navigator.clipboard.writeText(clientIp).then(
                        () => toast.success(t("common.copySuccess")),
                        () => toast.danger(t("common.copyFailed")),
                      );
                    }
                  : undefined
              }
            />
            <Metric
              label={t("dashboard.runningDuration")}
              value={clientRunningDurationLabel(client, locale)}
              title={t("dashboard.clientRunningSince", {
                date: formatDateTime(client.installation.createdAt),
              })}
              preserveValue
            />
            <Metric
              label={t("dashboard.totalTokens")}
              value={clientTotalTokensLabel(allShares)}
              title={t("dashboard.clientTotalTokensDetail", {
                count: allShares.length,
                total: new Intl.NumberFormat(locale).format(clientTotalTokensUsed(allShares)),
              })}
              preserveValue
            />
            <Metric
              label={t("dashboard.version")}
              value={versionLabel}
              title={client.installation.appVersion || versionLabel}
              preserveValue
            />
            <Metric
              label={t("dashboard.uptime24h")}
              value={`${onlineRate.toFixed(1)}%`}
              title={onlineTitle}
              tone={onlineRate < 90 ? "warning" : "success"}
            />
            <Metric
              label={t("dashboard.shares")}
              value={sharesMetricValue}
              title={sharesMetricTitle}
              tone={sharesMetricTone}
            />
            <Metric
              label={t("dashboard.lastSeen")}
              value={formatRelativeTime(client.installation.lastSeenAt, locale)}
              tone={state === "offline" ? "danger" : "default"}
            />
            {deadline ? (
              <Metric
                label={t(deadline.label)}
                value={deadline.due ? t("dashboard.pendingCleanup") : formatRelativeTime(deadline.at, locale)}
                title={formatDateTime(deadline.at)}
                tone="danger"
              />
            ) : null}
          </div>

          <ClientHeaderInlineButton
            aria-label={`${t(expanded ? "dashboard.collapseClient" : "dashboard.expandClient")} · ${identity}`}
            aria-expanded={expanded}
            aria-controls={sharesPanelId}
            disabled={!onToggleExpanded}
            onClick={onToggleExpanded}
            className="inline-flex size-9 items-center justify-center justify-self-end self-center rounded-md text-slate-500 transition-colors enabled:hover:bg-slate-100 enabled:hover:text-slate-700 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30 disabled:text-slate-300"
          >
            <ChevronDown
              aria-hidden="true"
              className={`h-[18px] w-[18px] stroke-[1.75] transition-transform duration-200 ease-out ${expanded ? "rotate-180" : ""}`}
            />
          </ClientHeaderInlineButton>
        </div>

        <div id={sharesPanelId} hidden={!expanded} className="min-w-0">
          {expanded && (
            <ShareScroller
              shares={shares}
              offers={offers}
              totalCount={allShares.length}
              onOpenShare={onOpenShare}
              onEditShare={onEditShare}
              onConnectShare={onConnectShare}
            />
          )}
        </div>
      </Card.Content>
    </Card>
  );
}

function Metric({ label, value, title, tone = "default", preserveValue = false, actionLabel, onValueClick }: { label: string; value: string; title?: string; tone?: "default" | "success" | "warning" | "danger"; preserveValue?: boolean; actionLabel?: string; onValueClick?: () => void }) {
  const color = tone === "success" ? "text-emerald-700" : tone === "warning" ? "text-amber-700" : tone === "danger" ? "text-rose-700" : "text-foreground";
  const valueClassName = `text-xs font-semibold ${preserveValue ? "font-mono whitespace-nowrap tabular-nums" : "truncate"} ${color}`;
  return (
    <div className="grid min-w-0 gap-1" title={title}>
      <span className="select-text font-mono text-[11px] uppercase tracking-[0.12em] text-muted-foreground">{label}</span>
      {onValueClick ? (
        <button
          type="button"
          data-no-row-drawer
          aria-label={actionLabel}
          title={actionLabel}
          onClick={(event) => {
            event.stopPropagation();
            onValueClick();
          }}
          className="inline-flex min-w-0 items-center justify-self-start gap-1 rounded text-left hover:text-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-primary/30"
        >
          <strong className={valueClassName}>{value}</strong>
          <Copy className="h-3 w-3 shrink-0 text-slate-400" aria-hidden />
        </button>
      ) : <strong className={`select-text ${valueClassName}`}>{value}</strong>}
    </div>
  );
}

export function ClientBoard({
  clients,
  pendingClients,
  shares,
  guide,
  tokenTrial,
  onChanged,
}: {
  clients: DashboardClient[];
  pendingClients?: DashboardPendingClient[];
  shares: ShareView[];
  guide: ReturnType<typeof useMarketGuide>;
  tokenTrial?: string;
  onChanged?: () => Promise<void> | void;
}) {
  const { locale, t } = useLocaleText();
  const router = useRouter();
  const { session } = useAuth();
  const authed = !!session?.authenticated;
  const sessionEmail = normalizeEmail(session?.user?.email);
  const hasViewerIdentity = authed && !!sessionEmail;
  const focus = useDashboardFocus();
  const { issuesOnly, setIssuesOnly, regionFilters, setRegionFilters, clearRegionFilters } = useDashboardViewState();
  const { trackOperation } = useOperationVerification();
  const [selectedClientId, setSelectedClientId] = React.useState("");
  const [selectedShareId, setSelectedShareId] = React.useState("");
  const [editingShare, setEditingShare] = React.useState<{ share: ShareView; focusLimits?: boolean } | null>(null);
  const [connectShare, setConnectShare] = React.useState<{ shareId: string; image?: import("@/lib/share-onboarding").ImageTestIntent; test?: boolean } | null>(null);
  const [subdomainChangeTargetId, setSubdomainChangeTargetId] = React.useState("");
  const [logClientId, setLogClientId] = React.useState("");
  const [filtersOpen, setFiltersOpen] = React.useState(false);
  const [installOpen, setInstallOpen] = React.useState(false);
  const [boardViewRaw, setBoardView] = usePersistentState<BoardView>("tokenswitch_router_board_view_v2", "share");
  // A link temporarily pins the target above the filtered results. Never
  // overwrite the recipient's preferred view, region, status or provider.
  const linkedId = focus.target?.source === "share-link" ? focus.target.id : "";
  const boardView = linkedId ? "share" : boardViewFrom(boardViewRaw);
  const leaveLink = () => { if (linkedId) focus.clearFocus(); };
  // Several providers can be selected at once; an empty list shows them all.
  const [providerFilterRaw, setProviderFilterRaw] = usePersistentState<string[] | string>("tokenswitch_router_board_provider_v1", []);
  const setProviderFilter = React.useCallback((next: string[]) => setProviderFilterRaw(next), [setProviderFilterRaw]);
  const favorites = useShareFavorites();
  const [favoritesScopeRaw, setFavoritesScope] = React.useState(false);
  // The legacy seat catalog still contributes to public Share ordering.
  const [rentableShareIds, setRentableShareIds] = React.useState<ReadonlySet<string>>(() => new Set());
  const filtersRef = React.useRef<HTMLDivElement>(null);
  const [query, setQuery] = React.useState("");
  const hasSearchTerm = query.trim().length > 0;
  const [statusFilterRaw, setStatusFilter] = usePersistentState<ClientListTab>("tokenswitch_router_client_status_v1", "all");
  const [urlMine, setUrlMine] = React.useState(false);
  const personal = hasViewerIdentity && urlMine && !linkedId;
  const statusFilter = clientListTabFromQuery(statusFilterRaw, null, hasViewerIdentity);
  const modelRouting = useModelRoutingController(
    personal,
    hasViewerIdentity ? sessionEmail : "",
  );
  const [sortOrder, setSortOrder] = usePersistentState("tokenswitch_router_client_sort_v1", "tokens");
  const [expandedClientIds, setExpandedClientIds] = usePersistentState<string[] | null>(
    CLIENT_EXPANDED_STORAGE_KEY,
    null,
  );
  const lastLocatedFocusRef = React.useRef("");

  const favoritesScope = favorites.enabled && favoritesScopeRaw && !personal && !linkedId;
  const selectScope = (mine: boolean, favoritesOnly = false) => {
    setFavoritesScope(!mine && favoritesOnly);
    setUrlMine(mine);
    replaceClientListTabQuery(mine ? "mine" : "all");
  };

  React.useEffect(() => {
    if (sortOrder === "registered") setSortOrder("running");
  }, [setSortOrder, sortOrder]);

  React.useEffect(() => {
    const openMine = (view: BoardView) => {
      setBoardView(view);
      setProviderFilter([]);
      setFavoritesScope(false);
      setUrlMine(true);
      setStatusFilter("all");
      setIssuesOnly(false);
      setQuery("");
      clearRegionFilters();
    };
    const sync = () => {
      const mine = windowHasMineClientListTab();
      if (workspaceIntent(location.search) || (mine && new URLSearchParams(location.search).get("view") === "client")) openMine("client");
      else if (readConnectIntent(location.search)) openMine("share");
      else setUrlMine(mine);
    };
    sync();
    window.addEventListener("popstate", sync);
    const receive = () => {
      const target = readConnectIntent(location.search);
      if (!target) return;
      openMine("share");
      focus.setFocus({ kind: "share", id: target.shareId, source: "activity" });
    };
    const workspace = () => openMine("client");
    window.addEventListener(workspaceRequested, workspace);
    window.addEventListener(connectRequested, receive);
    return () => { window.removeEventListener("popstate", sync); window.removeEventListener(workspaceRequested, workspace); window.removeEventListener(connectRequested, receive); };
  }, [focus.setFocus, setBoardView, setProviderFilter, setStatusFilter, setIssuesOnly, clearRegionFilters]);

  React.useEffect(() => {
    const control = new AbortController();
    const load = async () => {
      if (document.visibilityState === "hidden") return;
      try {
        // ETag-cached: a refresh with nothing new costs a 304.
        const catalog = await getShareMarketCatalog(control.signal);
        if (control.signal.aborted) return;
        const ids = catalog.listings
          .filter((listing) => listingIdleCount(listing) > 0)
          .map((listing) => listing.shareId);
        setRentableShareIds((current) =>
          current.size === ids.length && ids.every((id) => current.has(id)) ? current : new Set(ids),
        );
      } catch {
        // Keep the last known order; seat-first sorting is only a convenience.
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 60_000);
    const onVisible = () => {
      if (document.visibilityState === "visible") void load();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      control.abort();
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  const sortedClients = React.useMemo(() => sortClients(clients), [clients]);
  const defaultExpandedClientId = sortedClients.reduce<DashboardClient | undefined>((best, client) => {
    return !best || (client.shareIds || []).length > (best.shareIds || []).length ? client : best;
  }, undefined)?.installation.id;
  const expandedClientIdSet = React.useMemo(
    () => new Set(expandedClientIds ?? (defaultExpandedClientId ? [defaultExpandedClientId] : [])),
    [defaultExpandedClientId, expandedClientIds],
  );
  const shareById = React.useMemo(() => new Map(shares.map((share) => [share.shareId, share])), [shares]);
  const shareGuide = guide.data?.share;
  const stock = marketStock(guide.data);
  const { offers, rentableIds } = React.useMemo(
    () => boardShareOffers(shareById, shareGuide, rentableShareIds, personal),
    [shareById, shareGuide, rentableShareIds, personal],
  );
  const mineShares = React.useMemo(() => hasViewerIdentity
    ? sortShares(listViewerShares(shares, sessionEmail)) : [], [hasViewerIdentity, sessionEmail, shares]);
  const clientById = React.useMemo(() => new Map(clients.map((client) => [client.installation.id, client])), [clients]);
  // The Router's per-viewer flag; the log API enforces the same roles.
  const canViewClientLogs = React.useCallback(
    (client: DashboardClient) => client.logCollectionEnabled === true && client.canViewLogs === true,
    [],
  );
  // The board offers "change subdomain" on the user's own online Clients; the
  // Router re-checks ownership, liveness and every blocker on submit.
  const canChangeSubdomain = React.useCallback(
    (target: DashboardClient) => {
      if (!sessionEmail || target.clientTunnel?.routeState !== "active" || !target.clientTunnel.enabled) return false;
      return normalizeEmail(target.clientTunnel.ownerEmail || target.installation.ownerEmail) === sessionEmail;
    },
    [sessionEmail],
  );
  // The user's offline Clients whose names can be adopted, offered as shortcuts.
  const offlineOwnClients = React.useMemo(
    () =>
      sessionEmail
        ? clients.filter((candidate) => {
            if (!candidate.clientTunnel?.subdomain || candidate.clientTunnel.routeState !== "offline") return false;
            return normalizeEmail(candidate.clientTunnel.ownerEmail || candidate.installation.ownerEmail) === sessionEmail;
          })
        : [],
    [clients, sessionEmail],
  );
  const linkedShareIds = React.useMemo(() => {
    const ids = new Set<string>();
    clients.forEach((client) => (client.shareIds || []).forEach((shareId) => ids.add(shareId)));
    return ids;
  }, [clients]);

  const sharesForClient = React.useCallback(
    (client?: DashboardClient) => sortShares((client?.shareIds || []).map((id) => shareById.get(id)).filter((share): share is ShareView => !!share)),
    [shareById],
  );
  const orphanShares = React.useMemo(() => sortShares(shares.filter((share) => !linkedShareIds.has(share.shareId))), [linkedShareIds, shares]);

  // The Client hosting each Share, for region filters and host-name search.
  const hostByShareId = React.useMemo(() => {
    const hosts = new Map<string, DashboardClient>();
    for (const client of sortedClients) {
      for (const shareId of client.shareIds || []) {
        if (!hosts.has(shareId)) hosts.set(shareId, client);
      }
    }
    for (const share of shares) {
      const host = share.installationId && clientById.get(share.installationId);
      if (host) hosts.set(share.shareId, host);
    }
    return hosts;
  }, [clientById, shares, sortedClients]);
  const mineGroups = React.useMemo(() => groupSharesByClient(mineShares, hostByShareId), [mineShares, hostByShareId]);
  const workspaces = useRentedWorkspaces(hasViewerIdentity, personal && boardView === "client", clientById);
  const mineClients = personalClients(sortedClients, hasViewerIdentity ? sessionEmail : "", workspaces.rows);
  const workspaceRowsBase = mineClients.workspaces.filter(lease => {
    const client = clientById.get(lease.installationId);
    const state = client ? clientOperationalSummary(client, sharesForClient(client)).state : null;
    if (statusFilter !== "all" && state !== statusFilter) return false;
    if (issuesOnly && state === "online") return false;
    const region = client?.installation.countryCode || client?.installation.region || lease.country || "";
    if (regionFilters.length && !regionFilters.includes(region)) return false;
    const term = query.trim().toLocaleLowerCase();
    return !term || includesQuery([lease.installationId, lease.alias, lease.title || "", lease.clientUrl], term)
      || (client && clientMatchesQuery(client, term));
  });
  const scopedShares = React.useCallback((client: DashboardClient) => personal
    ? mineGroups.byClient.get(client.installation.id) ?? []
    : sharesForClient(client), [personal, mineGroups, sharesForClient]);

  const regions = React.useMemo(() => Array.from(new Set(
    clients.map((client) => client.installation.countryCode || client.installation.region || "").filter(Boolean),
  )).sort((left, right) => left.localeCompare(right)), [clients]);
  const stableStateRanks = useStableOperationalRanks(sortedClients.map((client) => ({
    id: client.installation.id,
    state: clientOperationalSummary(client, scopedShares(client)).state,
  })));

  const clientRowsBase = React.useMemo(() => {
    if (boardView !== "client") return [];
    const normalizedQuery = query.trim().toLocaleLowerCase();
    const stableOrder = new Map(sortedClients.map((client, index) => [client.installation.id, index]));
    const rows = sortedClients
      .map((client) => {
        const allShares = sharesForClient(client);
        const clientMatch = !normalizedQuery || clientMatchesQuery(client, normalizedQuery);
        const matchedShares = clientMatch
          ? allShares
          : allShares.filter((share) => shareMatchesQuery(share, normalizedQuery));
        return {
          client,
          shares: matchedShares,
          allShares,
          state: clientOperationalSummary(client, allShares).state,
          clientMatch,
          runningDurationMs: clientRunningDurationMs(client),
          totalTokens: clientTotalTokensUsed(allShares),
        };
      })
      .filter((row) => {
        if (normalizedQuery && row.shares.length === 0 && !row.clientMatch) return false;
        const region = row.client.installation.countryCode || row.client.installation.region || "";
        if (regionFilters.length > 0 && !regionFilters.includes(region)) return false;
        if (statusFilter !== "all" && row.state !== statusFilter) return false;
        if (issuesOnly && row.state === "online") return false;
        return true;
      });
    rows.sort((left, right) => {
      if (sortOrder === "name") {
        const leftName = left.client.clientTunnel?.subdomain || left.client.installation.id;
        const rightName = right.client.clientTunnel?.subdomain || right.client.installation.id;
        return leftName.localeCompare(rightName, undefined, { sensitivity: "base" });
      }
      if (sortOrder === "recent") {
        return (
          (Date.parse(right.client.installation.lastSeenAt) || 0) -
          (Date.parse(left.client.installation.lastSeenAt) || 0)
        );
      }
      if (sortOrder === "running") {
        return (
          right.runningDurationMs - left.runningDurationMs ||
          (stableOrder.get(left.client.installation.id) || 0) -
            (stableOrder.get(right.client.installation.id) || 0)
        );
      }
      if (sortOrder === "tokens") {
        return (
          right.totalTokens - left.totalTokens ||
          (stableOrder.get(left.client.installation.id) || 0) -
            (stableOrder.get(right.client.installation.id) || 0)
        );
      }
      if (sortOrder === "shares") return right.allShares.length - left.allShares.length;
      if (focus.target)
        return (
          (stableOrder.get(left.client.installation.id) || 0) -
          (stableOrder.get(right.client.installation.id) || 0)
        );
      return (
        (stableStateRanks.get(left.client.installation.id) || 0) -
          (stableStateRanks.get(right.client.installation.id) || 0) ||
        (stableOrder.get(left.client.installation.id) || 0) -
          (stableOrder.get(right.client.installation.id) || 0)
      );
    });
    return rows;
  }, [
    boardView,
    focus.target,
    issuesOnly,
    query,
    regionFilters,
    sharesForClient,
    sortOrder,
    sortedClients,
    stableStateRanks,
    statusFilter,
  ]);

  // Status tabs count Clients in the Client view and Shares in the Share view.
  const clientSummary = React.useMemo(() => {
    const states = boardView === "share"
      ? shares.map(shareBoardState)
      : sortedClients.map((client) => clientOperationalSummary(client, sharesForClient(client)).state);
    return {
      all: states.length,
      online: states.filter((state) => state === "online").length,
      reconnecting: states.filter((state) => state === "reconnecting").length,
      degraded: states.filter((state) => state === "degraded").length,
      offline: states.filter((state) => state === "offline").length,
      issues: states.filter((state) => state !== "online").length,
    };
  }, [boardView, shares, sharesForClient, sortedClients]);

  const shareInRegion = React.useCallback((share: ShareView) => {
    if (!regionFilters.length) return true;
    const host = hostByShareId.get(share.shareId);
    return regionFilters.includes(host?.installation.countryCode || host?.installation.region || "");
  }, [hostByShareId, regionFilters]);

  // Every list below is first narrowed by status, search and region (the
  // "base"); the provider tab then filters it and rentable Shares go first.
  // Share view: every Share, those of each Client in board order, then the unlinked ones.
  const boardSharesBase = React.useMemo(() => {
    if (boardView !== "share") return [];
    const normalizedQuery = query.trim().toLocaleLowerCase();
    const all = [...sortedClients.flatMap((client) => sharesForClient(client)), ...orphanShares];
    return sortShareList(
      all.filter((share) => {
        if (!shareInStatusTab(share, statusFilter)) return false;
        if (issuesOnly && shareBoardState(share) === "online") return false;
        if (!shareInRegion(share)) return false;
        if (!normalizedQuery || shareMatchesQuery(share, normalizedQuery)) return true;
        const host = hostByShareId.get(share.shareId);
        return includesQuery([host?.clientTunnel?.subdomain, host?.installation.id], normalizedQuery);
      }),
      sortOrder,
    );
  }, [boardView, hostByShareId, issuesOnly, orphanShares, query, shareInRegion, sharesForClient, sortOrder, sortedClients, statusFilter]);

  const orphanSharesBase = React.useMemo(() => {
    if (boardView !== "client") return [];
    const normalizedQuery = query.trim().toLocaleLowerCase();
    return orphanShares.filter((share) => {
      if (normalizedQuery && !shareMatchesQuery(share, normalizedQuery)) return false;
      if (!shareInStatusTab(share, statusFilter)) return false;
      if (issuesOnly && shareBoardState(share) === "online") return false;
      return true;
    });
  }, [boardView, issuesOnly, orphanShares, query, statusFilter]);

  // Compute membership before the provider filter, so sibling tabs stay
  // selectable and their counts describe the currently selected scope.
  const scopedBoardShares = React.useMemo(() => {
    if (!personal || boardView !== "share") return boardSharesBase;
    const inScope = new Set(boardSharesBase.map(share => share.shareId));
    return sortShareList(mineShares.filter(share => inScope.has(share.shareId)), sortOrder);
  }, [personal, boardView, boardSharesBase, mineShares, sortOrder]);
  const scopedClientRows = personal ? clientRowsBase
    .filter(row => mineClients.boardIds.has(row.client.installation.id))
    .map(row => {
      const allShares = scopedShares(row.client);
      const matched = row.clientMatch ? allShares : allShares.filter(share => shareMatchesQuery(share, query.trim().toLocaleLowerCase()));
      return { ...row, allShares, shares: matched };
    })
    .filter(row => row.clientMatch || row.shares.length > 0) : clientRowsBase;
  const workspaceShareIds = new Set(workspaceRowsBase.flatMap(lease => lease.shareIds ?? []));
  const workspaceShares = personal && boardView === "client"
    ? mineShares.filter(share => workspaceShareIds.has(share.shareId)) : [];
  const inFavorites = (share: ShareView) => !favoritesScope || favorites.ids.has(share.shareId);
  const providerTabs = boardProviderTabs(shares, (boardView === "share" ? scopedBoardShares
    : [...scopedClientRows.flatMap(row => row.shares), ...(personal ? workspaceShares : orphanSharesBase)]).filter(inFavorites));
  const providerKeys = new Set(providerTabs.map(tab => tab.key));
  const providerFilter = providerSelectionFrom(providerFilterRaw).filter(key => providerKeys.has(key));
  const providerFilterKey = providerFilter.join("\n");
  const favoriteCount = shares.filter(share => favorites.ids.has(share.shareId)).length;
  const allScopeCount = boardView === "client"
    ? clientRowsBase.length + orphanSharesBase.length
    : boardSharesBase.length;
  const providerFilterActive = providerFilter.length > 0 || favoritesScope;
  const favoriteIds = favorites.ids;
  const pickShares = React.useCallback(
    (list: ShareView[]) => rentableFirst(list.filter((share) =>
      matchesProviders(share, providerFilterKey ? providerFilterKey.split("\n") : [])
      && (!favoritesScope || favoriteIds.has(share.shareId))), rentableIds),
    [providerFilterKey, favoritesScope, favoriteIds, rentableIds],
  );

  const openConnectShare = React.useCallback((share: ShareView, image?: import("@/lib/share-onboarding").ImageTestIntent) =>
    setConnectShare({ shareId: share.shareId, image }), []);
  const rental = useRentalConnect(mineShares, hasViewerIdentity ? sessionEmail : "", openConnectShare);
  React.useEffect(() => {
    if (rental.pin && focus.target?.id !== rental.pin && !rental.notice) rental.cancel();
  }, [rental.pin, focus.target?.id, rental.notice, rental.cancel]);
  const linkedShare = linkedId ? shareById.get(linkedId) : undefined;
  const visibleBoardShares = React.useMemo(() => {
    const visible = pickShares(scopedBoardShares);
    return linkedShare ? [linkedShare, ...visible.filter(share => share.shareId !== linkedShare.shareId)] : visible;
  }, [scopedBoardShares, pickShares, linkedShare]);
  const pinnedShare = rental.pin && mineShares.find(share => share.shareId === rental.pin);
  const visibleMineShares = pinnedShare && !visibleBoardShares.includes(pinnedShare)
    ? [pinnedShare, ...visibleBoardShares] : visibleBoardShares;
  const visibleOrphanShares = personal ? [] : pickShares(orphanSharesBase);
  const clientRows = scopedClientRows
    .map(row => ({ ...row, shares: pickShares(row.shares) }))
    .filter(row => !providerFilterActive || row.shares.length > 0);
  const visibleWorkspaceShares = pickShares(workspaceShares);
  const matchingWorkspaceShareIds = new Set(visibleWorkspaceShares.map(share => share.shareId));
  const workspaceRows = providerFilterActive
    ? workspaceRowsBase.filter(lease => lease.shareIds?.some(id => matchingWorkspaceShareIds.has(id)))
    : workspaceRowsBase;

  const openClient = React.useCallback((client: DashboardClient) => {
    setSelectedClientId(client.installation.id);
    focus.openDrawer("client", client.installation.id);
  }, [focus]);
  const closeClientDrawer = React.useCallback((open: boolean) => { if (!open) { setSelectedClientId(""); focus.closeDrawer(); } }, [focus]);
  const openShare = React.useCallback((share: ShareView) => {
    setSelectedShareId(share.shareId);
    focus.openDrawer("share", share.shareId);
  }, [focus]);
  const closeShareDrawer = React.useCallback((open: boolean) => {
    if (open) return;
    const closingShareId = selectedShareId;
    setSelectedShareId("");
    focus.closeDrawer();
    if (focus.target?.kind === "share" && focus.target.id === closingShareId) {
      focus.clearFocus();
    }
  }, [focus, selectedShareId]);
  const openEditShare = React.useCallback((share: ShareView, focusLimits?: boolean) => setEditingShare({ share, focusLimits }), []);
  const params = useSearchParams();
  const limits = params.get("limits");
  React.useEffect(() => {
    if (!authed || params.get("install") !== "client") return;
    setInstallOpen(true);
    const url = new URL(location.href);
    url.searchParams.delete("install");
    history.replaceState(history.state, "", url);
  }, [authed, params]);
  const { data, stale } = useDashboardData();
  React.useEffect(() => {
    if (!limits) return;
    // Read the live URL because setFocus consumes limits synchronously, even on a repeated effect.
    const target = shareLimitsTarget(location.search, authed && data && !stale ? shareById : null);
    if (!target) return;
    focus.setFocus({ kind: "share", id: target.id, source: "share-link" });
    if (target.edit) openEditShare(target.edit, true);
  }, [authed, data, stale, limits, shareById, focus.setFocus, openEditShare]);
  const closeEditShare = React.useCallback(() => setEditingShare(null), []);
  const closeConnectDialog = React.useCallback((open: boolean) => { if (!open) setConnectShare(null); }, []);
  const handleSaved = React.useCallback(async ({ appliedSynchronously }: { appliedSynchronously: boolean }) => {
    if (appliedSynchronously) toast.success(t("dashboard.operationObserved"));
    // A settings receipt proves the save; route health is unrelated. Queued
    // saves are shown inline in the editor, without a second toast lifecycle.
    await Promise.resolve(onChanged?.()).catch(() => undefined);
  }, [onChanged, t]);
  const [collapsedMine, setCollapsedMine] = React.useState(() => new Set<string>());
  const toggleClientExpanded = React.useCallback((clientId: string) => {
    if (personal) {
      setCollapsedMine(current => {
        const next = new Set(current);
        if (!next.delete(clientId)) next.add(clientId);
        return next;
      });
      return;
    }
    setExpandedClientIds((current) => {
      const next = new Set(current ?? (defaultExpandedClientId ? [defaultExpandedClientId] : []));
      if (next.has(clientId)) next.delete(clientId);
      else next.add(clientId);
      return Array.from(next);
    });
  }, [defaultExpandedClientId, personal, setExpandedClientIds]);

  React.useEffect(() => {
    if (!focus.target || focus.target.source === "share-link" || focus.target.source === "client-board" || focus.target.source === "map") return;
    const focusKey = `${focus.target.kind}:${focus.target.id}`;
    if (lastLocatedFocusRef.current === focusKey) return;
    lastLocatedFocusRef.current = focusKey;
    const clientId = focus.target.kind === "client"
      ? focus.target.id
      : Array.from(focus.relatedClientIds)[0];
    if (!clientId) return;
    window.requestAnimationFrame(() => {
      document.getElementById(`dashboard-client-${clientId}`)?.scrollIntoView({ behavior: preferredScrollBehavior(), block: "center" });
    });
  }, [focus.relatedClientIds, focus.target]);

  React.useEffect(() => {
    if (focus.drawerTarget?.kind === "client" && clientById.has(focus.drawerTarget.id)) setSelectedClientId(focus.drawerTarget.id);
    if (focus.drawerTarget?.kind === "share" && shareById.has(focus.drawerTarget.id)) setSelectedShareId(focus.drawerTarget.id);
  }, [clientById, focus.drawerTarget, shareById]);

  const selectedClient = selectedClientId ? clientById.get(selectedClientId) || null : null;
  const subdomainChangeTarget = subdomainChangeTargetId ? clientById.get(subdomainChangeTargetId) || null : null;
  const logClientCandidate = logClientId ? clientById.get(logClientId) || null : null;
  const logClient = logClientCandidate && canViewClientLogs(logClientCandidate) ? logClientCandidate : null;
  const subdomainChangeSources = React.useMemo(
    () =>
      subdomainChangeTarget
        ? offlineOwnClients.filter((client) => client.installation.id !== subdomainChangeTarget.installation.id)
        : [],
    [offlineOwnClients, subdomainChangeTarget],
  );
  const selectedShare = selectedShareId ? shareById.get(selectedShareId) || null : null;
  const currentEditingShare = editingShare && (shareById.get(editingShare.share.shareId) || editingShare.share);
  const policyClient = currentEditingShare?.installationId
    ? clientById.get(currentEditingShare.installationId)
    : undefined;
  const policyEditorClient = policyClientForShare(policyClient);
  const connectShareId = connectShare?.shareId || "";
  const connectLeaseId = workspaces.rows.find(row => row.shareIds?.includes(connectShareId))?.leaseId;
  const currentConnectShare = connectShareId ? shareById.get(connectShareId) || null : null;
  const selectedClientUrl = clientTunnelDisplayUrl(selectedClient?.clientTunnel?.tunnelUrl);
  const selectedDeadline = selectedClient ? clientOfflineDeadline(selectedClient) : undefined;
  const selectedClientSummary = selectedClient
    ? clientOperationalSummary(selectedClient, scopedShares(selectedClient))
    : null;
  const selectedApi = shareApiParts(selectedShare ?? undefined);

  React.useEffect(() => {
    if (logClientId && !logClient) setLogClientId("");
  }, [logClient, logClientId]);

  React.useEffect(() => {
    if (connectShareId && (!currentConnectShare || !canConnectShare(currentConnectShare))) setConnectShare(null);
  }, [connectShareId, currentConnectShare]);

  React.useEffect(() => {
    if (!filtersOpen) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Element | null;
      if (!target) return;
      if (filtersRef.current?.contains(target)) return;
      // HeroUI Select popovers portal outside the filter panel.
      if (target.closest?.('[role="listbox"], [data-slot="popover"], [data-rac]')) return;
      setFiltersOpen(false);
    };
    window.addEventListener("pointerdown", onPointerDown);
    return () => window.removeEventListener("pointerdown", onPointerDown);
  }, [filtersOpen]);

  // Older `?tab=mine&action=add-route` links point here: forward them.
  React.useEffect(() => {
    const shareId = modelRouteDeepLinkShareId(windowSearchString());
    if (shareId) router.replace(gatewayAddRouteHref(shareId));
  }, [router]);

  const routingShareById = React.useMemo(
    () => new Map(
      (modelRouting.profile?.eligibleShares || []).map((share) => [
        share.shareId,
        share,
      ]),
    ),
    [modelRouting.profile?.eligibleShares],
  );
  const activeFilterCount = regionFilters.length;
  const clientTabs: Array<{ value: ClientListTab; label: string; count: number }> = [
    { value: "all", label: t("dashboard.all"), count: clientSummary.all },
    { value: "online", label: t("common.online"), count: clientSummary.online },
    { value: "reconnecting", label: t("dashboard.reconnecting"), count: clientSummary.reconnecting },
    { value: "degraded", label: t("dashboard.degraded"), count: clientSummary.degraded },
    { value: "offline", label: t("common.offline"), count: clientSummary.offline },
  ];
  const listsShares = boardView === "share";
  const buyingHint = listsShares && !personal && !favoritesScope && shares.length > 0 && showShareBuyingHint(shares, authed) && (
    <ShareBuyingHint t={t} count={offers.size} total={shareById.size} settled={guide.settled}
      elsewhere={stock?.share} token={stock?.token} trial={tokenTrial} />
  );
  const mineCount = listsShares ? mineShares.length : mineClients.count;
  const mineIsEmpty = personal && mineCount === 0;
  const showWorkspaces = personal && !listsShares &&
    (workspaceRows.length > 0 || workspaces.loading || workspaces.failed || !!workspaces.pending);
  const resetBoardFilters = () => {
    setQuery("");
    setStatusFilter("all");
    selectScope(false);
    setProviderFilter([]);
    clearRegionFilters();
    setIssuesOnly(false);
  };
  const switchGroupClass = "inline-flex shrink-0 rounded-lg bg-slate-100 p-1 text-[11px]";
  const switchButtonClass = (on: boolean) => cn(
    "inline-flex items-center gap-1 rounded-md px-2.5 py-1.5 transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary",
    on ? "bg-white font-medium text-foreground shadow-sm" : "text-muted-foreground hover:text-foreground",
  );
  const providerTabClass = (on: boolean) => cn(
    "inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-xs transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary disabled:cursor-not-allowed disabled:opacity-50",
    on
      ? "bg-sky-100 font-semibold text-sky-800"
      : "bg-slate-100 font-medium text-slate-600 enabled:hover:bg-slate-200 enabled:hover:text-slate-900",
  );

  return (
    <section className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
      {rental.notice}
      {hasViewerIdentity && <PendingClients clients={pendingClients} />}
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-4">
        <div className="flex w-full min-w-0 flex-wrap items-center gap-3 sm:w-auto">
          <div role="group" aria-label={t("dashboard.boardView")} className={switchGroupClass}>
            {BOARD_VIEWS.map((view) => {
              const Icon = view === "client" ? Server : LayoutGrid;
              const on = boardView === view;
              return (
                <button
                  key={view}
                  type="button"
                  aria-pressed={on}
                  onClick={() => { leaveLink(); rental.cancel(); workspaces.cancel(); setBoardView(view); }}
                  className={switchButtonClass(on)}
                >
                  <Icon aria-hidden className="h-3.5 w-3.5" />
                  {t(view === "client" ? "dashboard.boardView.client" : "dashboard.boardView.share")}
                </button>
              );
            })}
          </div>
          <div className="inline-flex max-w-full overflow-x-auto rounded-lg bg-slate-100 p-1 text-[11px]">
            {clientTabs.map(({ value, label, count }) => (
              <button
                key={value}
                type="button"
                aria-pressed={statusFilter === value}
                onClick={() => {
                  leaveLink();
                  rental.cancel();
                  workspaces.cancel();
                  setStatusFilter(value);
                  if (value === "online" || value === "all") setIssuesOnly(false);
                }}
                className={`rounded-md px-2.5 py-1.5 transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring ${statusFilter === value ? "bg-white font-medium text-foreground shadow-sm" : value === "offline" ? "text-rose-700" : value === "reconnecting" ? "text-sky-700" : value === "degraded" ? "text-amber-700" : "text-muted-foreground"}`}
              >
                {label} · {count}
              </button>
            ))}
          </div>
          {personal ? null : (
            <button
              type="button"
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] font-medium text-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent"
              {...preloadOnIntent(preloadInstall)}
              onClick={() => setInstallOpen(true)}
            >
              <Plus aria-hidden className="h-3 w-3" />
              {t("dashboard.joinClient")}
            </button>
          )}
        </div>
        <div className="flex w-full min-w-0 items-center gap-2 sm:w-auto">
          <label className="flex h-9 min-w-0 flex-1 items-center gap-2 rounded-md border bg-white px-3 text-sm focus-within:border-primary/50 focus-within:ring-2 focus-within:ring-primary/10 sm:min-w-64">
            <Search className="h-4 w-4 shrink-0 text-muted-foreground" />
            <input
              value={query}
              onChange={(event) => { leaveLink(); rental.cancel(); setQuery(event.target.value); }}
              className="min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground"
              placeholder={t(listsShares ? "dashboard.searchShares" : "dashboard.searchClients")}
              aria-label={t(listsShares ? "dashboard.searchShares" : "dashboard.searchClients")}
            />
            {query ? (
              <button
                type="button"
                className="rounded p-0.5 text-muted-foreground hover:bg-slate-100 hover:text-foreground"
                aria-label={t("common.close")}
                onClick={() => setQuery("")}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            ) : null}
          </label>
          <div ref={filtersRef} className="relative shrink-0">
            <Button
              variant="outline"
              size="sm"
              className="h-9 gap-1.5 px-3 text-xs"
              aria-expanded={filtersOpen}
              aria-haspopup="dialog"
              onClick={() => setFiltersOpen((open) => !open)}
            >
              <ListFilter className="h-3.5 w-3.5" />
              {activeFilterCount
                ? t("dashboard.filterActive", { count: activeFilterCount })
                : t("dashboard.filter")}
              <ChevronDown
                className={`h-3.5 w-3.5 text-muted-foreground transition-transform ${filtersOpen ? "rotate-180" : ""}`}
              />
            </Button>
            {filtersOpen ? (
              <div
                role="dialog"
                aria-label={t("dashboard.filter")}
                className="absolute right-0 z-30 mt-2 w-[min(18rem,calc(100vw-2rem))] rounded-xl border border-border bg-card p-3 shadow-lg"
              >
                <div className="grid gap-3">
                  <label className="grid gap-1.5 text-xs text-muted-foreground">
                    {t("dashboard.region")}
                    <CompactRegionMultiSelect
                      values={regionFilters}
                      onChange={values => { leaveLink(); setRegionFilters(values); }}
                      options={regions.map((region) => ({ value: region, label: region }))}
                      allLabel={t("dashboard.allRegions")}
                      moreLabel={(count) => t("dashboard.regionsMore", { count })}
                      clearLabel={t("dashboard.clearRegionSelection")}
                      ariaLabel={t("dashboard.filterRegion")}
                      className="w-full"
                    />
                  </label>
                  <label className="grid gap-1.5 text-xs text-muted-foreground">
                    {t("dashboard.filterGeneral")}
                    <CompactSelect
                      value={sortOrder === "registered" ? "running" : sortOrder}
                      onChange={value => { leaveLink(); setSortOrder(value); }}
                      options={[
                        { value: "issues", label: t("dashboard.sortIssues") },
                        { value: "name", label: t("dashboard.sortName") },
                        { value: "recent", label: t("dashboard.sortRecent") },
                        { value: "running", label: t("dashboard.sortRunning") },
                        { value: "tokens", label: t("dashboard.sortTokens") },
                        { value: "shares", label: t("dashboard.sortShares") },
                      ]}
                      ariaLabel={t("dashboard.sortBy")}
                      className="w-full"
                    />
                  </label>
                  {activeFilterCount ? (
                    <button
                      type="button"
                      className="justify-self-start text-xs font-medium text-primary hover:underline"
                      onClick={() => { leaveLink(); clearRegionFilters(); }}
                    >
                      {t("dashboard.clearFilters")}
                    </button>
                  ) : null}
                </div>
              </div>
            ) : null}
          </div>
        </div>
      </div>

      {hasViewerIdentity || providerTabs.length ? (
        <div className="-mt-1 flex min-w-0 items-center gap-3">
          {hasViewerIdentity && (
            <div role="group" aria-label={t("dashboard.boardScope")} className={switchGroupClass}>
              {(["mine", ...(favorites.enabled ? ["favorites"] as const : []), "all"] as const).map(scope => {
                const current = personal ? "mine" : favoritesScope ? "favorites" : "all";
                const on = current === scope;
                return (
                  <button
                    key={scope}
                    type="button"
                    aria-pressed={on}
                    className={switchButtonClass(on)}
                    onClick={() => {
                      leaveLink();
                      if (on) return;
                      rental.cancel();
                      workspaces.cancel();
                      selectScope(scope === "mine", scope === "favorites");
                    }}
                  >
                    {scope === "favorites" ? <Star className="size-3" aria-hidden /> : null}
                    {t(scope === "mine" ? "dashboard.mine" : scope === "favorites" ? "dashboard.favorites" : "dashboard.all")}
                    <span className="tabular-nums">{scope === "mine" ? mineCount : scope === "favorites" ? favoriteCount : allScopeCount}</span>
                  </button>
                );
              })}
            </div>
          )}
          {personal && !listsShares && <ReservedClientAddresses key={sessionEmail} />}
          <div role="group" aria-label={t("dashboard.providerFilter")}
            className="flex min-w-0 items-center gap-1 overflow-x-auto">
            {providerTabs.map((tab) => {
              const on = providerFilter.includes(tab.key);
              const label = t("dashboard.providerTab", { provider: tab.label, count: tab.count });
              return (
                <button
                  key={tab.key}
                  type="button"
                  aria-pressed={on}
                  aria-label={label}
                  title={label}
                  disabled={!on && tab.count === 0}
                  className={providerTabClass(on)}
                  onClick={() => {
                    leaveLink();
                    rental.cancel();
                    workspaces.cancel();
                    setProviderFilter(on ? providerFilter.filter(key => key !== tab.key) : [...providerFilter, tab.key]);
                  }}
                >
                  <ShareProviderLogo provider={{ providerIdentity: tab.identity, providerName: tab.label }} size={16} />
                  <span className={cn("tabular-nums", on ? "text-sky-600" : "text-slate-400")}>{tab.count}</span>
                </button>
              );
            })}
            {providerFilter.length > 1 ? (
              <button
                type="button"
                aria-label={t("dashboard.providerClear")}
                title={t("dashboard.providerClear")}
                className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-900 focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary"
                onClick={() => { leaveLink(); setProviderFilter([]); }}
              >
                <X className="size-3.5" aria-hidden />
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {linkedShare && <FocusBar />}
      {showWorkspaces && (
        <RentedWorkspaces model={{ ...workspaces, rows: workspaceRows }} clients={clientById} shares={visibleWorkspaceShares}
          connect={(share, test) => setConnectShare({ shareId: share.shareId, test })} />
      )}

      <div className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
        {clientRows.length ? (
          clientRows.map(({ client, shares: visibleShares, allShares }) => {
            const id = client.installation.id;
            const forceOpen = hasSearchTerm || providerFilterActive || (personal && visibleShares.some(share => share.shareId === rental.pin));
            return (
              <ClientCard
                key={client.installation.id}
                client={client}
                shares={visibleShares}
                offers={offers}
                summaryShares={allShares}
                onOpenClient={openClient}
                onOpenShare={openShare}
                onEditShare={openEditShare}
                onConnectShare={openConnectShare}
                expanded={forceOpen || (personal ? !collapsedMine.has(id) : expandedClientIdSet.has(id))}
                onToggleExpanded={forceOpen ? undefined : () => toggleClientExpanded(id)}
                onOpenSubdomainChange={
                  canChangeSubdomain(client)
                    ? () => setSubdomainChangeTargetId(client.installation.id)
                    : undefined
                }
                onOpenLogs={
                  canViewClientLogs(client) ? () => setLogClientId(client.installation.id) : undefined
                }
              />
            );
          })
        ) : personal ? (
          visibleMineShares.length ? (
            <ShareScroller
              shares={visibleMineShares}
              offers={offers}
              totalCount={mineShares.length}
              onOpenShare={openShare}
              onEditShare={openEditShare}
              onConnectShare={openConnectShare}
            />
          ) : showWorkspaces || rental.notice ? null : (
            <EmptyBlock>
              <div className="grid justify-items-center gap-2">
                <span>{mineIsEmpty ? t(listsShares ? "dashboard.noMyShares" : "dashboard.noMyClients") : t("dashboard.noFilterResults")}</span>
                <button
                  type="button"
                  className="text-xs font-medium text-primary hover:underline"
                  onClick={() => {
                    setQuery("");
                    if (mineIsEmpty) selectScope(false);
                    setStatusFilter("all");
                    clearRegionFilters();
                    setIssuesOnly(false);
                    setProviderFilter([]);
                  }}
                >
                  {mineIsEmpty ? t("dashboard.showAll") : t("dashboard.clearFilters")}
                </button>
              </div>
            </EmptyBlock>
          )
        ) : boardView === "share" ? (
          visibleBoardShares.length ? (
            <ShareScroller
              shares={visibleBoardShares}
              offers={offers}
              buyingHint={buyingHint}
              totalCount={shares.length}
              onOpenShare={openShare}
              onEditShare={openEditShare}
              onConnectShare={openConnectShare}
            />
          ) : (
            <EmptyBlock>
              {buyingHint}
              <div className="grid justify-items-center gap-2">
                <span>{favoritesScope && !favoriteCount ? t("dashboard.noFavorites") : shares.length ? t("dashboard.noFilterResults") : t("dashboard.noShares")}</span>
                {shares.length && !(favoritesScope && !favoriteCount) ? (
                  <button type="button" className="text-xs font-medium text-primary hover:underline" onClick={resetBoardFilters}>
                    {t("dashboard.clearFilters")}
                  </button>
                ) : null}
              </div>
            </EmptyBlock>
          )
        ) : (
          <EmptyBlock>
            <div className="grid justify-items-center gap-2">
              <span>{sortedClients.length ? t("dashboard.noFilterResults") : t("dashboard.noClients")}</span>
              {sortedClients.length ? null : (
                <span className="flex flex-wrap justify-center gap-x-3 gap-y-1">
                  <a href="/client-market/?view=catalog" className="text-xs font-medium text-primary hover:underline">
                    {t("dashboard.emptyClients.rent")}
                  </a>
                  <a href="/account/wallet/" className="text-xs font-medium text-primary hover:underline">
                    {t("dashboard.emptyClients.balance")}
                  </a>
                </span>
              )}
              {sortedClients.length ? (
                <button
                  type="button"
                  className="text-xs font-medium text-primary hover:underline"
                  onClick={resetBoardFilters}
                >
                  {t("dashboard.clearFilters")}
                </button>
              ) : null}
            </div>
          </EmptyBlock>
        )}
      </div>

      {visibleOrphanShares.length ? (
        <div className="grid gap-3">
          <div className="font-mono text-[11px] uppercase tracking-[0.14em] text-muted-foreground">
            {t("dashboard.unlinkedClients")}{" "}
            <span className="font-semibold text-foreground">{visibleOrphanShares.length}</span>
          </div>
          <Card className="rounded-lg border bg-white p-0 shadow-sm">
            <Card.Content className="p-4">
              <ShareScroller
                shares={visibleOrphanShares}
                offers={offers}
                onOpenShare={openShare}
                onEditShare={openEditShare}
                onConnectShare={openConnectShare}
              />
            </Card.Content>
          </Card>
        </div>
      ) : null}

      {(selectedClient || selectedShare) && <BoardDrawers>{({
        Drawer, DrawerSection, ClientLinkedSharesPanel, ClientProvidersPanel, ClientOnlineHeatmap,
        ShareProvidersPanel, ShareModelHealthHeatmap, ShareEditStatusBanner, ShareEmailUsagePanel,
        ShareProviderRequestsPanel, ShareModelHealthChecks,
      }) => <>
      <Drawer.Backdrop isOpen={!!selectedClient} onOpenChange={closeClientDrawer}>
        <Drawer.Content placement="right">
          <Drawer.Dialog className={drawerDialogClassName}>
            <Drawer.CloseTrigger />
            <Drawer.Header>
              <Drawer.Heading className="pr-8 text-base">{t("dashboard.client")}</Drawer.Heading>
            </Drawer.Header>
            <Drawer.Body className="overflow-y-auto">
              {selectedClient ? (
                <div className="grid gap-5">
                  {selectedClientSummary && !["online", "available"].includes(selectedClientSummary.state) ? (
                    <OperationalDiagnosis
                      summary={selectedClientSummary}
                      kind="client"
                      deadline={selectedDeadline}
                    />
                  ) : null}
                  <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-xs">
                    <dt className="text-slate-500">URL</dt>
                    <dd className="flex min-w-0 items-start gap-1.5">
                      <span className="min-w-0 break-all font-mono font-medium text-slate-900">
                        {selectedClientUrl || "-"}
                      </span>
                      {selectedClientUrl ? (
                        <button
                          type="button"
                          aria-label={t("common.copy")}
                          title={t("common.copy")}
                          className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-slate-400 transition-colors hover:bg-slate-100 hover:text-slate-700"
                          onClick={() => {
                            void navigator.clipboard.writeText(selectedClientUrl).then(
                              () => toast.success(t("common.copySuccess")),
                              () => toast.danger(t("common.copyFailed")),
                            );
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" aria-hidden />
                        </button>
                      ) : null}
                    </dd>
                    <dt className="text-slate-500">{t("dashboard.owner")}</dt>
                    <dd className="min-w-0 break-all font-medium text-slate-900">
                      {clientOwnerEmail(selectedClient)}
                    </dd>
                    {selectedClient.rental && <>
                      <dt className="text-slate-500">{t("dashboard.renter")}</dt>
                      <dd className="break-all">{selectedClient.rental.tenantEmail || t("clientMarket.shop.rentedOut")}</dd>
                      {selectedClient.rental.migrationRequired && <>
                        <dt className="text-slate-500">{t("dashboard.rentalMigration")}</dt>
                        <dd>{t("lease.migrationHelp")}</dd>
                      </>}
                    </>}
                    <dt className="text-slate-500">{t("dashboard.region")}</dt>
                    <dd
                      className="min-w-0 font-medium text-slate-900"
                      title={clientRegionIpTitle(selectedClient.installation)}
                    >
                      {clientRegionLabel(selectedClient.installation)}
                    </dd>
                    <dt className="text-slate-500">{t("dashboard.version")}</dt>
                    <dd className="min-w-0 font-mono font-medium text-slate-900">
                      {clientPlatformLabel(selectedClient)}
                    </dd>
                    <dt className="text-slate-500">{t("dashboard.online")}</dt>
                    <dd className="min-w-0 font-medium text-slate-900">
                      {(selectedClient.onlineRate24h || 0).toFixed(1)}% /{" "}
                      {formatAgeDaysOrHours(selectedClient.installation.createdAt, locale)}
                    </dd>
                    {selectedDeadline ? (
                      <>
                        <dt className="text-rose-700">{t(selectedDeadline.label)}</dt>
                        <dd
                          className="min-w-0 font-medium text-rose-700"
                          title={formatDateTime(selectedDeadline.at)}
                        >
                          {selectedDeadline.due ? t("dashboard.pendingCleanup") : formatRelativeTime(selectedDeadline.at, locale)}
                          <span className="ml-1 font-normal text-slate-500">
                            · {formatDateTime(selectedDeadline.at)}
                          </span>
                        </dd>
                      </>
                    ) : null}
                  </dl>
                  <ClientOnlineHeatmap installationId={selectedClient.installation.id} />
                  <DrawerSection label={t("dashboard.linkedShares")}>
                    <ClientLinkedSharesPanel
                      shares={scopedShares(selectedClient)}
                      onEdit={openEditShare}
                      t={t}
                    />
                  </DrawerSection>
                  <DrawerSection label={t("dashboard.providers")}>
                    <ClientProvidersPanel shares={scopedShares(selectedClient)} />
                  </DrawerSection>
                </div>
              ) : null}
            </Drawer.Body>
          </Drawer.Dialog>
        </Drawer.Content>
      </Drawer.Backdrop>

      <Drawer.Backdrop isOpen={!!selectedShare} onOpenChange={closeShareDrawer}>
        <Drawer.Content placement="right">
          <Drawer.Dialog className={drawerDialogClassName}>
            <Drawer.CloseTrigger />
            <Drawer.Header>
              <div className="min-w-0 pr-8">
                <Drawer.Heading className="break-all font-mono text-base">
                  {selectedApi.apiUrl}
                </Drawer.Heading>
                {selectedShare?.description ? (
                  <p className="mt-2 whitespace-pre-wrap break-words text-xs leading-5 text-muted-foreground">
                    {selectedShare.description}
                  </p>
                ) : null}
              </div>
            </Drawer.Header>
            <Drawer.Body className="overflow-y-auto">
              {selectedShare ? (
                <div className="grid gap-5">
                  <ShareOfferRow offer={offers.get(selectedShare.shareId)} locale={locale} detail={stock && {
                    share: selectedShare, listed: stock.listed, seats: shareGuide?.open === false ? rentableShareIds : undefined, t,
                  }} />
                  {selectedShare.activeEdit?.status === "rejected" ? (
                    <ShareEditStatusBanner share={selectedShare} t={t} refresh={() => handleSaved({ appliedSynchronously: false })} />
                  ) : null}
                  <OperationalDiagnosis summary={shareOperationalSummary(selectedShare)} kind="share" routeHealth={selectedShare.routeHealth} />
                  <DrawerSection label={t("dashboard.providers")}>
                    <ShareProvidersPanel share={selectedShare} />
                  </DrawerSection>
                  <ShareModelHealthHeatmap shareId={selectedShare.shareId} />
                  {selectedShare ? (
                    <ShareEmailUsagePanel key={selectedShare.shareId} share={selectedShare} />
                  ) : null}
                  {selectedShare ? (
                    <ShareProviderRequestsPanel
                      key={`${selectedShare.shareId}:requests`}
                      share={selectedShare}
                    />
                  ) : null}
                  <DrawerSection label={t("dashboard.modelHealthChecks")}>
                    <ShareModelHealthChecks checks={selectedShare.recentModelHealthChecks || []} />
                  </DrawerSection>
                </div>
              ) : null}
            </Drawer.Body>
          </Drawer.Dialog>
        </Drawer.Content>
      </Drawer.Backdrop>
      </>}</BoardDrawers>}

      {currentEditingShare && <ShareEditDialog
        share={currentEditingShare}
        focusLimits={editingShare?.focusLimits}
        policyClient={policyEditorClient}
        onClose={closeEditShare}
        onSaved={handleSaved}
      />}
      {currentConnectShare && canConnectShare(currentConnectShare) && <ShareConnectDialog
        share={currentConnectShare}
        initialTab={connectShare?.test ? "test" : "setup"}
        clientLeaseId={connectLeaseId}
        autoImage={connectShare?.image}
        directApiUrl={routingShareById.get(connectShareId)?.directApiUrl}
        open
        onOpenChange={closeConnectDialog}
      />}
      {subdomainChangeTarget && <ClientSubdomainChangeDialog
        target={subdomainChangeTarget}
        offlineClients={subdomainChangeSources}
        open
        onOpenChange={(open) => !open && setSubdomainChangeTargetId("")}
        onCompleted={async () => {
          setSubdomainChangeTargetId("");
          await onChanged?.();
        }}
      />}
      {logClient?.logCollectionEnabled && <ClientLogsDialog
        client={logClient}
        open
        onOpenChange={(open) => !open && setLogClientId("")}
      />}
      {installOpen && <InstallGuideDialog
        open
        onOpenChange={setInstallOpen}
        titleKey="dashboard.joinClient"
        descriptionKey="dashboard.installClientHint"
        commands={[
          {
            labelKey: "dashboard.installCommand",
            command: buildClientInstallCommand({
              ownerEmail: session?.user?.email || t("dashboard.installClientCommandOwnerPlaceholder"),
            }),
          },
          { labelKey: "dashboard.uninstallCommand", command: buildClientUninstallCommand() },
        ]}
      />}
    </section>
  );
}
