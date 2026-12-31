"use client";
import { RentalQuotaPanel, RentalQuotaProvider } from "./share-market/rental-quota";

import * as React from "react";
import { Button } from "@heroui/react";
import { Settings2, ShoppingCart } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { connectHref, connectRequested, type RentalReceipt } from "@/lib/share-onboarding";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { ShareConnectCredentials, preloadCredentials } from "./lazy-share-connect";
import { getShareRentalOrderStatus } from "@/lib/api";
import { closeRental, openRental } from "@/lib/rental-navigation";
import { clientSeatGroups, clientShareEntryLabel, getClientRentalContexts, getClientSeatContext, getClientShareEntries,
  type ClientShareEntry, type ClientShareSeatContext } from "@/lib/client-share-market";
import { readAuthState } from "@/lib/auth";
import { useQuotaActor, valueReadinessActor } from "@/lib/use-value-quota-readiness";
import { readShareCheckoutRecovery } from "@/lib/share-checkout-recovery";

const seatRegions = ["clients", "market", "share-market", "client-market", "account", "other"] as const;
const [ClientShareDialogs, preloadSeat] = lazyModule(
  async () => (await import("./client-share-dialogs")).ClientShareDialogs,
  { regions: seatRegions },
);
const [ClientShareOwnerManagement, preloadOwner] = lazyModule(
  async () => (await import("./client-share-owner-management")).ClientShareOwnerManagement,
  { regions: [...seatRegions, "settings"] },
);

type Selection = { shareId: string; seatId?: string; subscriptionId?: string };
type Context = {
  entries: Map<string, ClientShareEntry>;
  recovery: ClientShareEntry[];
  revision: number;
  recoveryError: boolean;
  summaryError: boolean;
  more: boolean;
  loading: boolean;
  loadMore(): void;
  retry(): void;
  register(id: string): () => void;
  open(selection: Selection): void;
};
const MarketContext = React.createContext<Context | null>(null);
const POLL_MS = 15_000;
function fromLocation(): Selection | null {
  const q = new URLSearchParams(window.location.search);
  const shareId = q.get("marketShare");
  if (!shareId || !/^[A-Za-z0-9_-]{1,256}$/.test(shareId)) return null;
  const valid = (v: string | null) => v && /^[A-Za-z0-9_-]{1,256}$/.test(v) ? v : undefined;
  return { shareId, seatId: valid(q.get("seatId")), subscriptionId: valid(q.get("subscriptionId")) };
}
function replaceSelection(selection: Selection | null) {
  const url = new URL(window.location.href);
  for (const key of ["marketShare", "seatId", "subscriptionId"]) url.searchParams.delete(key);
  if (selection) {
    url.searchParams.set("marketShare", selection.shareId);
    if (selection.seatId) url.searchParams.set("seatId", selection.seatId);
    if (selection.subscriptionId) url.searchParams.set("subscriptionId", selection.subscriptionId);
  }
  window.history.replaceState(window.history.state, "", `${url.pathname}${url.search}${url.hash}`);
}

/** Key the private subtree by the login context, not just the user ID. */
export function ClientShareMarketProvider({ children, onChanged, catalog = false }: { catalog?: boolean; children: React.ReactNode; onChanged: () => Promise<void> | void }) {
  const { session } = useAuth();
  const actor = useQuotaActor();
  const localEmail = readAuthState().email?.toLowerCase();
  // Cookie-only sessions are valid too. If a browser login is changing,
  // however, never reuse the previous account's still-loading session.
  const authenticated = !!session?.authenticated && !!session.user && (!localEmail || session.user.email.toLowerCase() === localEmail);
  const userId = authenticated ? session!.user!.id : "";
  return <ClientShareMarketSession key={`${userId}:${actor}`} catalog={catalog} actor={actor} userId={userId} onChanged={onChanged}>{children}</ClientShareMarketSession>;
}

type SessionProps = { catalog: boolean; actor: string; userId: string; onChanged: () => Promise<void> | void };

function useShareSession({ actor, userId, onChanged, catalog }: SessionProps) {
  const { passwordSettingsOpen } = useAuth();
  const registrations = React.useRef(new Map<string, number>());
  const [ids, setIds] = React.useState<string[]>([]);
  const [entries, setEntries] = React.useState(new Map<string, ClientShareEntry>());
  const [recovery, setRecovery] = React.useState<ClientShareEntry[]>([]);
  const [recoveryError, setRecoveryError] = React.useState(false);
  const [summaryError, setSummaryError] = React.useState(false);
  const [pages, setPages] = React.useState(1);
  const [more, setMore] = React.useState(false);
  const [loading, setLoading] = React.useState(!!userId);
  const [tick, retry] = React.useReducer(n => n + 1, 0);
  const [linkError, setLinkError] = React.useState(false);
  const [lookupRevision, retryLookup] = React.useReducer(n => n + 1, 0);
  const [selection, setSelection] = React.useState<Selection | null>(null);
  const [detail, setDetail] = React.useState<ClientShareSeatContext | null>(null);
  const detailRef = React.useRef<ClientShareSeatContext | null>(null);
  detailRef.current = detail;
  const [detailPages, setDetailPages] = React.useState(1);
  const [detailError, setDetailError] = React.useState(false);
  const [detailLoading, setDetailLoading] = React.useState(false);
  const [loginWaiting, setLoginWaiting] = React.useState(false);
  const current = React.useCallback(() => actor === valueReadinessActor(), [actor]);
  const register = React.useCallback((id: string) => {
    const map = registrations.current;
    map.set(id, (map.get(id) ?? 0) + 1);
    setIds([...map.keys()].sort());
    return () => {
      const count = (map.get(id) ?? 1) - 1;
      if (count) map.set(id, count); else map.delete(id);
      setIds([...map.keys()].sort());
    };
  }, []);
  // Include deep-linked Shares even when their card has not mounted yet.
  const idsKey = [...new Set([...ids, ...(selection ? [selection.shareId] : [])])].sort().join(",");
  const ownerMode = !!selection && !selection.subscriptionId && entries.get(selection.shareId)?.entryKind === "manage";
  const waitingForEntry = !!selection && !selection.subscriptionId && !entries.has(selection.shareId) && !summaryError;
  const changed = async () => {
    if (!current()) return;
    retry();
    await onChanged();
  };
  const onConnect = React.useCallback((receipt: RentalReceipt) => {
    setSelection(null);
    setDetail(null);
    window.history.replaceState(window.history.state, "", connectHref(receipt.shareId, receipt.subscriptionId));
    window.dispatchEvent(new Event(connectRequested));
  }, []);
  const [interacting, setInteracting] = React.useState(false);
  const blocked = interacting || passwordSettingsOpen || loginWaiting;
  // A purchase without a receipt needs the checkout even on a plain home URL.
  const [pendingOrder] = React.useState(() => !catalog && !!userId && !!readShareCheckoutRecovery(userId + ":" + actor)?.pending);

  React.useEffect(() => {
    let lookup: AbortController | undefined;
    const read = () => {
      lookup?.abort();
      if (!current()) return;
      const target = fromLocation();
      setSelection(target);
      setDetail(null);
      setDetailPages(1);
      setLinkError(false);
      const id = new URLSearchParams(location.search).get("subscriptionId");
      if (!catalog || !userId || target || !id) return;
      lookup = new AbortController();
      const { signal } = lookup;
      void getShareRentalOrderStatus(id, signal).then(receipt => {
        if (!receipt.shareId || receipt.subscriptionId !== id) throw new Error("Invalid subscription");
        if (!signal.aborted && current() && new URLSearchParams(location.search).get("subscriptionId") === id) setSelection({ shareId: receipt.shareId, subscriptionId: id });
      }).catch(() => {
        if (!signal.aborted && current()) setLinkError(true);
      });
    };
    read();
    window.addEventListener("popstate", read);
    return () => { lookup?.abort(); window.removeEventListener("popstate", read); };
  }, [current, catalog, userId, lookupRevision]);
  React.useEffect(() => {
    const changed = (event: Event) => setLoginWaiting(!!(event as CustomEvent<{ open: boolean }>).detail?.open);
    window.addEventListener("router-login-dialog-changed", changed);
    return () => window.removeEventListener("router-login-dialog-changed", changed);
  }, []);
  const activating = catalog && recovery.some(entry => entry.rentalState === "pending");
  React.useEffect(() => {
    const timer = window.setInterval(() => { if (document.visibilityState !== "hidden" && !blocked && !ownerMode && current()) retry(); }, activating ? 4_000 : POLL_MS);
    const visible = () => { if (document.visibilityState !== "hidden" && !blocked && !ownerMode && current()) retry(); };
    document.addEventListener("visibilitychange", visible);
    return () => { window.clearInterval(timer); document.removeEventListener("visibilitychange", visible); };
  }, [blocked, ownerMode, current, activating]);
  React.useEffect(() => {
    const controller = new AbortController();
    // Batch the mounted cards, rather than one request for each card.
    const timer = window.setTimeout(() => {
      const requested = idsKey ? idsKey.split(",") : [];
      void Promise.all(Array.from({ length: Math.ceil(requested.length / 100) }, (_, i) => getClientShareEntries(requested.slice(i * 100, (i + 1) * 100), controller.signal)))
        .then(pages => { if (!controller.signal.aborted && current()) { setEntries(new Map(pages.flatMap(p => p.items).map(e => [e.shareId, e]))); setSummaryError(false); } })
        .catch(() => { if (!controller.signal.aborted && current()) setSummaryError(true); });
    }, 80);
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [idsKey, tick, current]);
  React.useEffect(() => {
    if (!userId) return;
    const controller = new AbortController();
    setLoading(true);
    void (async () => {
      let cursor: string | null = null;
      const items: ClientShareEntry[] = [];
      const seen = new Set<string>();
      for (let i = 0; catalog || i < pages; i++) {
        const page = await getClientRentalContexts(cursor, controller.signal);
        items.push(...page.items); cursor = page.nextCursor;
        if (!cursor) break;
        if (seen.has(cursor)) throw new Error("Repeated rental cursor");
        seen.add(cursor);
      }
      if (!controller.signal.aborted && current()) { setRecovery([...new Map(items.map(entry => [entry.shareId, entry])).values()]); setMore(!!cursor); setRecoveryError(false); }
    })().catch(() => { if (!controller.signal.aborted && current()) setRecoveryError(true); })
      .finally(() => { if (!controller.signal.aborted && current()) setLoading(false); });
    return () => controller.abort();
  }, [userId, pages, tick, current, catalog]);
  const shareId = selection?.shareId;
  const selectedSub = selection?.subscriptionId;
  React.useEffect(() => {
    if (!shareId || ownerMode || waitingForEntry) { setDetail(null); return; }
    const controller = new AbortController();
    // A Share that is already on screen stays there. Only the first load,
    // or a switch to another Share, replaces the body with the loading row.
    if (detailRef.current?.shareId !== shareId) {
      setDetailLoading(true);
      setDetail(null);
      setDetailError(false);
    }
    void (async () => {
      let cursor: string | null = null;
      let result: ClientShareSeatContext | null = null;
      const seen = new Set<string>();
      for (let i = 0; i < detailPages; i++) {
        const page = await getClientSeatContext(shareId, { cursor, subscriptionId: selectedSub }, controller.signal);
        result = result ? { ...page, subscriptions: [...new Map([...result.subscriptions, ...page.subscriptions].map(s => [s.id, s])).values()] } : page;
        cursor = page.nextCursor;
        if (!cursor) break;
        if (seen.has(cursor)) throw new Error("Repeated seat cursor");
        seen.add(cursor);
      }
      if (selectedSub && !result?.subscriptions.some(row => row.id === selectedSub)) throw new Error("Missing rental");
      if (!controller.signal.aborted && current()) { setDetail(result); setDetailError(false); }
    })().catch(() => { if (!controller.signal.aborted && current()) setDetailError(true); })
      .finally(() => { if (!controller.signal.aborted && current()) setDetailLoading(false); });
    return () => controller.abort();
  }, [shareId, selectedSub, detailPages, tick, userId, current, ownerMode, waitingForEntry]);
  const open = (next: Selection) => {
    if (!current() || blocked) return;
    setLinkError(false);
    if (selection?.shareId !== next.shareId) setDetail(null);
    setDetailPages(1);
    setSelection(next);
    if (catalog && next.subscriptionId) openRental("subscriptionId", next.subscriptionId);
    else replaceSelection(next);
  };
  const close = () => {
    if (blocked) return;
    setSelection(null);
    setDetail(null);
    if (catalog && selectedSub) closeRental("subscriptionId");
    else replaceSelection(null);
  };
  const groups = detail ? clientSeatGroups(detail) : null;
  const requestedSub = detail?.subscriptions.find(s => s.id === selectedSub);
  const sub = requestedSub ?? (!selectedSub && groups?.mine.length === 1 ? groups.mine[0] : undefined);
  const ownLive = !!groups?.mine.length;
  const entryMap = new Map([...recovery.map(e => [e.shareId, e] as const), ...entries]);
  const state = detail?.resourceState;
  const viewingRental = !!selectedSub || ownLive || !!sub || entryMap.get(shareId ?? "")?.entryKind === "rental";
  const context = { entries: entryMap, revision: tick, recovery, recoveryError, summaryError, more, loading, loadMore: () => setPages(n => n + 1), retry, register, open };
  const quota = !!userId && (catalog || viewingRental || Array.from(entryMap.values()).some(entry => entry.entryKind === "rental"));
  const dialogs = {
    actor, userId, catalog, selection, setSelection, replaceSelection, setLoginWaiting, setInteracting,
    detail, detailLoading, detailError, setDetailPages, waitingForEntry, viewingRental, groups, requestedSub, sub,
    loginWaiting, passwordSettingsOpen, current, changed, onConnect, close, retry, state, shareId, ownLive, entryMap, ownerMode,
  };
  return { context, quota, dialogs, blocked, linkError, retryLookup, setLinkError, pendingOrder, interacting };
}

export type ClientShareDialogProps = ReturnType<typeof useShareSession>["dialogs"];

function ClientShareMarketSession({ children, ...props }: SessionProps & { children: React.ReactNode }) {
  const { t } = useLocaleText();
  const { context, quota, dialogs, blocked, linkError, retryLookup, setLinkError, pendingOrder, interacting } = useShareSession(props);
  const { ownerMode, selection, current, actor, close, changed } = dialogs;
  return <MarketContext.Provider value={context}>
    <RentalQuotaProvider enabled={quota} revision={context.revision}>
    {linkError && <div role="alert" className="flex items-center gap-2 text-sm text-danger">
      {t("clientRentals.detailError")}
      <Button size="sm" variant="outline" onPress={retryLookup}>{t("common.retry")}</Button>
      <Button size="sm" variant="ghost" onPress={() => { setLinkError(false); closeRental("subscriptionId"); }}>{t("common.close")}</Button>
    </div>}
    {children}
    {ownerMode && selection && !blocked && current() ? <ClientShareOwnerManagement key={`${actor}:${selection.shareId}`} shareId={selection.shareId} actor={actor} onClose={close} onChanged={changed} /> : null}
    {((selection && !ownerMode) || interacting || pendingOrder) && <ClientShareDialogs {...dialogs} />}
    </RentalQuotaProvider>
  </MarketContext.Provider>;
}

export function ClientShareMarketEntryButton({ shareId }: { shareId: string }) {
  const context = React.useContext(MarketContext);
  const register = context?.register;
  const { t } = useLocaleText();
  React.useEffect(() => register?.(shareId), [register, shareId]);
  const entry = context?.entries.get(shareId);
  if (!entry || entry.entryKind === "none") return null;
  const rental = entry.entryKind === "rental";
  const Icon = rental || entry.entryKind === "manage" ? Settings2 : ShoppingCart;
  return <div className="flex min-w-0 flex-wrap items-center justify-end gap-1.5" data-no-row-drawer>
    {rental && <RentalQuotaPanel shareId={shareId} preloadManage={preloadSeat} onManage={() => context?.open({ shareId })} />}
    {rental && entry.rentalState && entry.rentalState !== "ready" && <span className="text-xs text-amber-800">
      {t(entry.rentalState === "pending" ? "onboard.sync" : "shareRent.receipt.inactive")}
    </span>}
    <button type="button" data-no-row-drawer aria-haspopup="dialog"
      {...preloadOnIntent(entry.entryKind === "manage" ? preloadOwner : preloadSeat)}
      className="inline-flex h-9 items-center gap-1.5 rounded-md px-3 text-xs font-semibold text-primary hover:bg-primary/5 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      onClick={event => { event.stopPropagation(); context?.open({ shareId }); }}>
      <Icon className="size-3.5" />{t(rental ? "onboard.manage" : clientShareEntryLabel(entry.entryKind))}
    </button>
  </div>;
}

export function useCatalogRentals() {
  const context = React.useContext(MarketContext)!;
  const entries = React.useMemo(() => context.recovery.filter(entry => entry.entryKind === "rental"), [context.recovery]);
  return {
    entries,
    revision: context.revision,
    open: context.open,
    preload: preloadSeat,
    loading: context.loading,
    failed: context.recoveryError,
    retry: context.retry,
  };
}

function RecoveryCard({ entry, open }: { entry: ClientShareEntry; open: Context["open"] }) {
  const { t } = useLocaleText();
  const [expanded, setExpanded] = React.useState(false);
  const address = entry.rentalState === "ready" && ["listed", "unlisted"].includes(entry.resourceState) && entry.subdomain;
  return <article className="grid min-w-0 content-start gap-3 rounded-lg border border-border bg-background p-4">
    <div className="min-w-0">
      <p className="break-all text-sm font-medium">{entry.subdomain || entry.shareId}</p>
      <p className="mt-1 text-xs text-muted-foreground">
        {t(entry.resourceState === "missing" ? "clientShares.missing" : entry.rentalState === "pending" ? "shareRent.receipt.pending"
          : entry.rentalState === "inactive" || entry.resourceState === "inactive" ? "shareRent.receipt.inactive"
          : entry.resourceState === "listed" ? "clientShares.recovery" : "clientShares.unlisted")}
      </p>
    </div>
    <div className="flex flex-wrap gap-2">
      {address && <Button variant="primary" size="sm" aria-expanded={expanded} {...preloadOnIntent(preloadCredentials)} onPress={() => setExpanded(!expanded)}>{t("dashboard.connectAction")}</Button>}
      <Button variant="outline" size="sm" {...preloadOnIntent(entry.entryKind === "manage" ? preloadOwner : preloadSeat)} onPress={() => open({ shareId: entry.shareId })}>{t(clientShareEntryLabel(entry.entryKind))}</Button>
    </div>
    {address && expanded && <ShareConnectCredentials shareId={entry.shareId} subdomain={address} />}
  </article>;
}

export function ClientShareRecoveryCards({ knownShareIds, rentalsOnly }: { knownShareIds: string[]; rentalsOnly?: boolean }) {
  const context = React.useContext(MarketContext);
  const { t } = useLocaleText();
  if (!context) return null;
  const missing = context.recovery.filter(entry => (!rentalsOnly || entry.entryKind === "rental") && !knownShareIds.includes(entry.shareId));
  if (!missing.length && !context.recoveryError && !context.summaryError && !context.more) return null;
  return <section className="grid gap-3" aria-label={t("clientShares.recovery")}>
    {context.recoveryError || context.summaryError ? <div role="alert" className="flex flex-wrap items-center justify-between gap-2 text-sm text-danger"><span>{t("clientShares.contextError")}</span><Button size="sm" variant="outline" onPress={context.retry}>{t("common.retry")}</Button></div> : null}
    <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">{missing.map(entry => <RecoveryCard key={entry.shareId} entry={entry} open={context.open} />)}</div>
    {context.more ? <Button variant="outline" isDisabled={context.loading} onPress={context.loadMore}>{context.loading ? t("common.loading") : t("clientShares.more")}</Button> : null}
  </section>;
}
