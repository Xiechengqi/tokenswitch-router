"use client";

import * as React from "react";
import Link from "next/link";
import { Bell, Check, CheckCheck, ChevronDown, Loader2, RefreshCw, Settings2 } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DASHBOARD_ACCOUNT_NOTIFICATIONS_PATH, shareDailyHref } from "@/lib/dashboard-nav";
import { appendNotificationPage, canMarkNotificationRead, clientNotificationActions, getNotifications, groupNotifications, groupedMarketAction, hasQuotaFit, isChannelNotice, isNotificationUnread, localizedNotice, markNotificationRead, notificationAmount, notificationCategoryKey, notificationKindKey, notificationHref, shareAccessActionKey, shareTrialAction,
  notificationCountMismatch, pastNotificationSummary, reconcileNotificationPage, shouldLoadMoreForUnread, updateNotificationRead, type NotificationFeed, type UserNotification } from "@/lib/user-notifications";
import { retiredAlertLabel } from "@/lib/alerting";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import { alertCriteriaText, voucherAlertNotificationText } from "@/components/market/alerts/messages";
import { listingMessage } from "@/components/market/token/supply-state";
import { familyKeyName } from "@/components/market/daily/model";
import { useClock } from "@/components/market/daily/common";
import { outageMessage, renewalTopup } from "@/components/market/daily/messages";
import { noticeAdvice } from "@/components/market/token/plan-advice";
import { providerCategoryKeyLabel } from "@/lib/provider-presentation";
import { cn } from "@/lib/utils";
import { getMarketTodos, notificationBadge, notificationSeenAt, type MarketTodos } from "@/lib/market-todos";
import { MarketTodoList } from "./market-todo-list";

const REFRESH_MS = 60_000;
type FeedRequest = { cursor?: string; reconcile?: boolean };

/** A business-event feed, independent from email delivery and chat unread state. */
export function NotificationsBell() {
  const { session } = useAuth();
  const userId = session?.user?.id;
  const { locale, t } = useLocaleText();
  const panelId = React.useId();
  const [open, setOpen] = React.useState(false);
  const [{ items, nextCursor: cursor, readThrough, unread }, setFeed] = React.useState<NotificationFeed>({
    items: [], nextCursor: null, readThrough: null, unread: 0,
  });
  const [seenAt, setSeenAt] = React.useState(0);
  const [expanded, setExpanded] = React.useState<ReadonlySet<string>>(() => new Set());
  const [todos, setTodos] = React.useState<MarketTodos>({ items: [], total: 0 });
  const [todoError, setTodoError] = React.useState(false);
  const todoVersion = React.useRef(0);
  const [loading, setLoading] = React.useState(false);
  const [busyId, setBusyId] = React.useState<string | null>(null);
  const [error, setError] = React.useState(false);
  const [panelOffset, setPanelOffset] = React.useState(0);
  const rootRef = React.useRef<HTMLDivElement>(null);
  const triggerRef = React.useRef<HTMLButtonElement>(null);
  const listRef = React.useRef<HTMLDivElement>(null);
  const versionRef = React.useRef(0);
  const busyRef = React.useRef(false);
  const readsRef = React.useRef({ pending: new Set<string>(), overlap: false, resume: null as FeedRequest | null });
  const loadingRef = React.useRef<FeedRequest | null>(null);
  const checkMergedCount = React.useRef(false);
  const openRef = React.useRef(false);

  // Pagination and marking a record read must not cancel the independent checklist.
  const loadTodos = React.useCallback(async () => {
    const version = ++todoVersion.current;
    try {
      const page = await getMarketTodos();
      if (version !== todoVersion.current) return;
      setTodos(page);
      setTodoError(false);
    } catch {
      if (version === todoVersion.current) setTodoError(true);
    }
  }, []);

  const load = React.useCallback(async (request: FeedRequest = {}) => {
    if (!request.cursor) void loadTodos();
    else if (loadingRef.current) return;
    const reads = readsRef.current;
    if (reads.pending.size) {
      if (!request.cursor || !reads.resume) reads.resume = request;
      return;
    }
    const version = ++versionRef.current;
    loadingRef.current = request;
    setLoading(true);
    try {
      const page = await getNotifications(request.cursor);
      if (version !== versionRef.current) return;
      checkMergedCount.current = !!request.cursor;
      if (request.cursor) {
        setFeed(current => appendNotificationPage(current, page));
      } else {
        setFeed(current => request.reconcile ? reconcileNotificationPage(current, page) : page);
      }
      // Only a list the user can see moves the dot's boundary.
      setSeenAt(userId ? notificationSeenAt(userId, openRef.current ? page.items : []) : 0);
      setError(false);
    } catch {
      if (version === versionRef.current) setError(true);
    } finally {
      if (version === versionRef.current) { loadingRef.current = null; setLoading(false); }
    }
  }, [loadTodos, userId]);

  // Only retry a merge or a receipt, never the fresh first page itself.
  React.useEffect(() => {
    if (!checkMergedCount.current || loadingRef.current || readsRef.current.pending.size) return;
    checkMergedCount.current = false;
    if (notificationCountMismatch(items, cursor, unread)) void load({ reconcile: true });
  }, [items, cursor, unread, load]);

  React.useEffect(() => {
    void load();
    const refresh = () => {
      if (document.visibilityState !== "visible") return;
      // Preserve the reader's pagination and position in an open panel.
      if (openRef.current) void loadTodos();
      else void load();
    };
    const timer = window.setInterval(refresh, REFRESH_MS);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      versionRef.current += 1;
      todoVersion.current += 1;
    };
  }, [load, loadTodos]);

  React.useEffect(() => {
    if (!open) return;
    const placePanel = () => {
      const right = rootRef.current?.getBoundingClientRect().right ?? window.innerWidth;
      const width = Math.min(320, window.innerWidth - 32);
      setPanelOffset(Math.max(0, width + 16 - right));
    };
    placePanel();
    window.addEventListener("resize", placePanel);
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") { openRef.current = false; setOpen(false); triggerRef.current?.focus(); }
    };
    const onPointer = (event: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) { openRef.current = false; setOpen(false); }
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onPointer);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onPointer);
      window.removeEventListener("resize", placePanel);
    };
  }, [open]);

  const toggle = () => {
    openRef.current = !openRef.current;
    setOpen(openRef.current);
    if (openRef.current) {
      setExpanded(new Set());
      listRef.current?.scrollTo(0, 0);
      void load();
    }
  };

  const togglePast = (id: string) => setExpanded(current => {
    const next = new Set(current);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  });

  const markRead = async (item: UserNotification | "all", fromLink = false) => {
    const reads = readsRef.current;
    if (!fromLink && busyRef.current) return;
    if (item === "all" ? !unread || !readThrough : !canMarkNotificationRead(item, reads.pending)) return;
    const id = item === "all" ? item : item.id;
    // Invalidate older pages once. Concurrent writes share the version until the last reply.
    const version = reads.pending.size ? versionRef.current : ++versionRef.current;
    reads.overlap ||= reads.pending.size > 0;
    reads.pending.add(id);
    reads.resume ??= loadingRef.current;
    loadingRef.current = null;
    setLoading(false);
    if (fromLink) {
      const now = new Date().toISOString();
      setFeed(current => updateNotificationRead(current, id, now));
    } else {
      busyRef.current = true;
      setBusyId(id);
      setError(false);
    }
    try {
      const result = await markNotificationRead(id, id === "all" ? readThrough! : undefined, fromLink);
      if (version !== versionRef.current) return;
      // Overlapping replies can carry counts from different snapshots in either order.
      const count = reads.overlap ? undefined : result.unread;
      if (id === "all") {
        reads.resume = {};
        if (count !== undefined) setFeed(current => ({ ...current, unread: count }));
      } else {
        checkMergedCount.current = count !== undefined;
        setFeed(current => updateNotificationRead(current, id, result.readAt, count));
      }
    } catch {
      if (version !== versionRef.current) return;
      if (fromLink) setFeed(current => updateNotificationRead(current, id, null));
      else setError(true);
    } finally {
      if (version === versionRef.current) {
        reads.pending.delete(id);
        if (!fromLink) { busyRef.current = false; setBusyId(null); }
        if (!reads.pending.size) {
          const { resume, overlap } = reads;
          reads.resume = null;
          reads.overlap = false;
          if (resume || overlap) void load(resume ?? { reconcile: true });
        }
      }
    }
  };

  // A whole page can collapse into one past group while every unread notification is on a later page.
  React.useEffect(() => {
    if (!open || loading || error || busyId || readsRef.current.pending.size) return;
    if (cursor && shouldLoadMoreForUnread(items, cursor, unread)) void load({ cursor });
  }, [open, loading, error, busyId, items, cursor, unread, load]);

  React.useEffect(() => {
    const list = listRef.current;
    if (!open || !cursor || !list) return;
    const onScroll = () => {
      if (list.scrollTop + list.clientHeight < list.scrollHeight - 96) return;
      void load({ cursor });
    };
    list.addEventListener("scroll", onScroll, { passive: true });
    return () => list.removeEventListener("scroll", onScroll);
  }, [cursor, load, open]);

  const regionNames = React.useMemo(() => new Intl.DisplayNames([locale], { type: "region" }), [locale]);
  const alertNames = React.useMemo(() => ({
    providerName: (key: string) => familyKeyName(key, providerCategoryKeyLabel(key, locale)),
    countryName: (code: string) => (/^[A-Z]{2}$/.test(code) ? regionNames.of(code) || code : code),
  }), [locale, regionNames]);
  const alertWords = React.useCallback((zhText: string, enText: string) => locale === "zh-CN" ? zhText : enText, [locale]);
  const clock = useClock();

  const badge = notificationBadge(todos.total, unread, items, seenAt);
  const label = t("notificationCenter.bellCounts", { total: todos.total, unread });

  return (
    <div ref={rootRef} className="relative">
      <button ref={triggerRef} type="button" aria-label={label} title={label} aria-expanded={open} aria-controls={panelId} onClick={toggle}
        className="relative inline-flex size-11 items-center justify-center rounded-md text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-700 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring active:bg-slate-200">
        <Bell className="size-4" aria-hidden="true" />
        {badge === "dot" ? <span className="absolute right-2 top-2 size-2 rounded-full bg-sky-600" aria-hidden="true" />
          : badge ? <span className="absolute right-1 top-1 inline-flex min-w-4 items-center justify-center rounded-full bg-rose-600 px-1 text-[0.65rem] font-semibold leading-4 text-white" aria-hidden="true">{badge}</span> : null}
      </button>
      <div id={panelId} role="region" aria-label={t("notificationCenter.title")} hidden={!open} style={{ right: -panelOffset }}
        className="absolute right-0 top-full z-40 mt-2 w-[min(20rem,calc(100vw-2rem))] overflow-hidden rounded-xl border border-slate-300 bg-card shadow-[0_16px_24px_rgba(0,0,0,0.1)] animate-fade-in-up">
        <div ref={listRef} className="max-h-[min(34rem,calc(100dvh-9rem))] overflow-y-auto overscroll-contain">
        {todoError && <p role="alert" className="px-3 py-2 text-xs text-rose-800">{t("notificationCenter.todo.unavailable")}</p>}
        {open && todos.total > 0 && <MarketTodoList page={todos} />}
        <div className="flex flex-wrap items-center gap-1 border-b border-border px-3 py-1.5">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("notificationCenter.recent")}</h3>
          <button type="button" disabled={loading || !!busyId} onClick={() => void load()} aria-label={t("common.reload")} title={t("common.reload")}
            className="ml-auto inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-muted-foreground hover:bg-muted focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring disabled:opacity-40">
            <RefreshCw className="size-3.5" aria-hidden="true" />
          </button>
          <button type="button" disabled={!unread || !readThrough || loading || !!busyId} onClick={() => void markRead("all")}
            className="inline-flex h-9 items-center gap-1.5 rounded-lg px-2 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring disabled:opacity-40">
            {busyId === "all" ? <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <CheckCheck className="size-3.5" aria-hidden="true" />}
            {t("marketNotifications.markAllRead")}
          </button>
        </div>
        <p className="sr-only" aria-live="polite">{loading ? t("common.loading") : ""}</p>
        {error ? <p role="alert" className="px-4 py-2 text-xs text-destructive">{t("notificationCenter.unavailable")}</p> : null}
        <ul className="divide-y divide-border">
          {groupNotifications(items, expanded).map(group => {
            const titles: string[] = [];
            const entries = group.items.map(item => {
              const isUnread = isNotificationUnread(item);
              const resolved = item.category === "system" && item.eventKind === "operator_alert_resolved";
              const order = item.eventKind === "voucher_order_updated";
              const clientActions = clientNotificationActions(item);
              const batch = groupedMarketAction(item);
              const dailyGroup = item.objectKind === "share_daily" && Array.isArray(item.payload.items);
              const alertCopy = localizedNotice(item, locale, clock.at);
              const quotaSummary = (item.eventKind === "share_daily_sold" || item.eventKind === "share_daily_started") && alertCopy?.summary;
              const buyerEmail = item.payload.role === "provider" && typeof item.payload.buyerEmail === "string" ? item.payload.buyerEmail : null;
              const waiting = item.eventKind === "share_daily_order_waiting" || (item.eventKind === "share_daily_paused" && item.payload.waitingStart === true);
              const amount = order || clientActions || dailyGroup || quotaSummary || waiting ? null : notificationAmount(item);
              const outage = outageMessage(item.eventKind, item.payload, alertWords, clock.at, alertCopy);
              const summary = outage?.detail || alertCopy?.summary;
              const namesClient = summary && (item.eventKind === "client_offline" || item.eventKind === "client_recovered");
              const renewal = item.eventKind === "share_daily_renewal" || item.eventKind === "share_daily_renewal_short" || (item.eventKind === "share_daily_paused" && !waiting);
              const trial = shareTrialAction(item);
              const sellerListings = item.eventKind === "share_daily_listing_idle" || item.eventKind === "share_daily_ending" || item.eventKind === "share_listing_expiring" || item.eventKind === "share_daily_order_failed" || item.eventKind === "share_daily_order_waiting";
              const channelNotice = isChannelNotice(item);
              const advice = item.objectKind === "token_balance" ? noticeAdvice(item.payload) : null;
              const voucherCriteria = item.payload.criteria && typeof item.payload.criteria === "object" && !Array.isArray(item.payload.criteria)
                ? item.payload.criteria as Record<string, unknown>
                : {};
              const voucherCopy = item.eventKind === "market_alert_matched" && item.payload.market === "voucher"
                ? voucherAlertNotificationText(voucherCriteria, alertWords)
                : null;
              const title = outage?.title || alertCopy?.title || voucherCopy?.title || t(notificationKindKey(item.eventKind), {
                services: typeof item.payload.services === "string" ? item.payload.services : "",
              });
              if (group.items.length > 1) {
                titles.push(title);
                if (!group.expanded) return null;
              }
              const topup = !item.ended && renewal && renewalTopup(item.payload.shortfallUnits);
              const retired = retiredAlertLabel(item.payload.kind, item.payload.reason);
              const followLink = (event: React.MouseEvent) => {
                if ((event.button === 0 || event.button === 1) && event.target instanceof Element && event.target.closest("a[href]")) {
                  void markRead(item, true);
                }
              };
              return <li key={item.id} className={cn("flex min-w-0 items-start gap-3 px-4 py-3 text-sm", isUnread && "bg-accent/[0.03]", item.ended && "text-slate-600")}>
                <span className={cn("mt-1.5 size-2 shrink-0 rounded-full", isUnread ? "bg-accent" : "bg-transparent")} aria-hidden="true" />
                <div className="min-w-0 flex-1" onClick={followLink} onAuxClick={followLink}>
                  <p className="mb-0.5 text-[11px] text-muted-foreground">{t(channelNotice ? "account.notifications.title" : notificationCategoryKey(item))}</p>
                  <p className={cn(item.ended ? "flex min-w-0 items-center gap-1.5" : "wrap-anywhere", isUnread && "font-semibold")}>
                    {item.ended ? <span className="min-w-0 truncate" title={title}>{title}</span> : title}
                    {item.ended && !resolved ? (
                      <span className="inline-flex shrink-0 items-center whitespace-nowrap rounded-full border border-slate-300 px-2 py-0.5 text-[11px] font-medium text-slate-600">{t("notificationCenter.past")}</span>
                    ) : null}
                    {isUnread ? <span className="sr-only"> · {t("marketNotifications.unread")}</span> : null}
                  </p>
                  {!clientActions && !namesClient && item.category === "client" && typeof item.payload.clientLabel === "string" ? <p className="mt-1 break-words text-xs text-muted-foreground">{item.payload.clientLabel}</p> : null}
                  {item.eventKind === "earnings_converted" && (
                    <p className="mt-1 text-xs leading-5 text-slate-600">{t("walletPage.topupNote", { sell: t("walletPage.sellLink") })}</p>
                  )}
                  {item.objectKind === "token_listing" && item.eventKind !== "market_sold" && item.eventKind !== "share_daily_ended" ? (
                    <p className={cn("mt-1 wrap-anywhere text-xs leading-5", item.ended ? "text-slate-500" : "text-slate-600")}>
                      {typeof item.payload.share === "string" && <span className="font-medium">{item.payload.share} · </span>}
                      {listingMessage(alertWords, item.payload.reason, item.payload.allShares === true)}
                    </p>
                  ) : null}
                  {item.objectKind === "token_source_request" && typeof item.payload.share === "string" ? (
                    <p className="mt-1 break-words text-xs leading-5 text-slate-600">
                      <span className="font-medium">{item.payload.share}</span>
                      {typeof item.payload.reason === "string" ? ` · ${item.payload.reason}` : alertCopy ? "" : ` · ${alertWords("现在可以挂售了", "You can list it now")}`}
                    </p>
                  ) : null}
                  {item.objectKind === "token_key" && !alertCopy && typeof item.payload.label === "string" ? (
                    <p className="mt-1 break-words text-xs text-muted-foreground">
                      {item.payload.label}
                      {typeof item.payload.limitUnits === "string" ? ` · ${formatWalletUnits(item.payload.limitUnits as string)}` : ""}
                    </p>
                  ) : null}
                  {item.objectKind === "token_balance" && typeof item.payload.availableUnits === "string" ? (
                    <p className="mt-1 break-words text-xs text-muted-foreground">{formatWalletUnits(item.payload.availableUnits as string)}</p>
                  ) : null}
                  {advice ? <p className="mt-1 break-words text-xs leading-5 text-slate-600 tabular-nums">{alertWords(advice.zh, advice.en)}</p> : null}
                  {!outage && !waiting && !sellerListings && item.objectKind === "share_daily" && (typeof item.payload.share === "string" || buyerEmail) && !(Number(item.payload.count) > 1) ? (
                    <p className="mt-1 wrap-anywhere text-xs text-muted-foreground">
                      {typeof item.payload.share === "string" ? item.payload.share : "Share"}
                      {buyerEmail ? ` · ${buyerEmail}` : ""}
                      {!quotaSummary && typeof item.payload.dailyUsd === "number" ? ` · $${item.payload.dailyUsd}${alertWords("/天", " a day")}` : ""}
                    </p>
                  ) : null}
                  {item.objectKind === "market_access_request" && typeof item.payload.targetLabel === "string" ? (
                    <p className="mt-1 break-words text-xs text-muted-foreground">
                      {String(item.payload[item.eventKind === "market_access_requested" ? "buyerEmail" : "supplierEmail"] ?? "")} · {item.payload.targetLabel}
                      {item.eventKind === "market_access_rejected" && typeof item.payload.reason === "string" ? ` · ${item.payload.reason}` : ""}
                    </p>
                  ) : null}
                  {item.eventKind === "market_alert_matched" && typeof item.payload.market === "string" && item.payload.criteria && typeof item.payload.criteria === "object" && !Array.isArray(item.payload.criteria) ? (
                    <p className="mt-1 break-words text-xs text-muted-foreground">
                      {voucherCopy?.body ?? alertCriteriaText(item.payload.market as "token" | "share" | "client" | "voucher", item.payload.criteria as Record<string, unknown>, alertWords, alertNames)}
                      {item.payload.needsApproval === true ? ` · ${alertWords("需要卖家先批准", "Seller approval is required first")}` : ""}
                    </p>
                  ) : null}
                  {summary ? <p className={cn("mt-0.5 whitespace-pre-line wrap-anywhere text-xs leading-5", item.ended ? "text-slate-500" : "text-slate-600")}>{summary}</p> : null}
                  {resolved ? <span className={cn("mt-1 inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] font-medium", retired ? "text-muted-foreground" : "border-emerald-200 bg-emerald-50 text-emerald-700")}>{t(retired ?? "notificationCenter.resolvedBadge")}</span> : null}
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    {amount ? <span className="tabular-nums">{amount} · </span> : null}
                    {new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(item.createdAt))}
                  </p>
                  {["wallet_transfer_sent", "wallet_transfer_received", "wallet_transfer_pending", "wallet_transfer_cancelled"].includes(item.eventKind) ? <p className="mt-1 break-all text-xs text-muted-foreground">{String(item.payload[item.eventKind === "wallet_transfer_received" ? "senderEmail" : "recipientEmail"] ?? "")}</p> : null}
                  {item.eventKind === "commission_policy_changed" && typeof item.payload.rateBps === "number" && typeof item.payload.effectiveAt === "string" && Number.isFinite(Date.parse(item.payload.effectiveAt)) ? <p className="mt-1 text-xs leading-5 text-muted-foreground">{t("commission.scheduled", { rate: (item.payload.rateBps / 100).toString(), time: new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(item.payload.effectiveAt)) })}</p> : null}
                  {item.ended ? (
                    item.category !== "system" || session?.isAdmin ? (
                      <a href={notificationHref(item)} className="mt-1 inline-flex h-9 items-center text-xs text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">{t("notificationCenter.view")}</a>
                    ) : null
                  ) : clientActions ? (
                    <div className="flex min-w-0 flex-wrap gap-x-3">
                      {clientActions.map(({ label, href }) => (
                        <a key={label} href={href} className="inline-flex min-h-9 items-center text-xs text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">{t(label)}</a>
                      ))}
                    </div>
                  ) : trial || hasQuotaFit(item) || sellerListings ? (
                    <a href={notificationHref(item)} className="button button--outline mt-1 h-9 text-xs focus-visible:outline-offset-[-2px]">
                      {trial ? alertWords(trial.zh, trial.en) : t(sellerListings ? "notificationCenter.viewListings" : "shareMarket.fit.action")}
                    </a>
                  ) : channelNotice || item.category !== "system" || session?.isAdmin ? (
                    <a href={notificationHref(item)} className="mt-1 inline-flex h-9 items-center text-xs text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">{batch ? alertWords(batch.zh, batch.en) : t(shareAccessActionKey(item))}</a>
                  ) : null}
                  {!item.ended && advice ? (
                    <a href={advice.href} className="ml-3 inline-flex h-9 items-center text-xs text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">{alertWords("看这份包月", "View subscription")}</a>
                  ) : null}
                  {!item.ended && item.eventKind === "share_daily_quota_used" && item.payload.overflowLimitUsd === 0 && (
                    <a href={shareDailyHref("mine", item.objectId) + "&adjust=overflow"} className="ml-3 inline-flex min-h-9 items-center text-xs text-primary underline underline-offset-2 focus-visible:outline-offset-[-2px]">{t("shareMarket.overflow.enable")}</a>
                  )}
                  {topup ? <a href={topup} className="button button--primary ml-3 mt-1 h-9 text-xs focus-visible:outline-offset-[-2px]">{alertWords("去充值", "Top up")}</a> : null}
                </div>
                {isUnread ? <button type="button" aria-label={t("marketNotifications.markRead")} title={t("marketNotifications.markRead")} disabled={!!busyId} onClick={() => void markRead(item)}
                  className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring disabled:opacity-40">
                  {busyId === item.id ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden="true" /> : <Check className="size-4" aria-hidden="true" />}
                </button> : null}
              </li>;
            });
            const n = group.items.length;
            if (n === 1) return entries[0];
            const region = `${panelId}-past-${encodeURIComponent(group.id)}`;
            return <li key={group.id} className="min-w-0">
              <button type="button" aria-expanded={group.expanded} aria-controls={region} aria-describedby={`${region}-summary`}
                aria-label={group.expanded ? t("notificationCenter.hidePast") : t("notificationCenter.showPast", { n })}
                onClick={() => togglePast(group.id)}
                className="flex min-h-11 w-full min-w-0 items-center gap-3 py-3 pl-9 pr-4 text-left text-slate-600 transition-colors hover:text-slate-900 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
                <span className="min-w-0 flex-1">
                  <span className="block text-sm">{t("notificationCenter.pastCount", { n })}</span>
                  <span id={`${region}-summary`} className="mt-0.5 line-clamp-2 wrap-anywhere text-xs leading-5">{pastNotificationSummary(titles, locale)}</span>
                </span>
                <ChevronDown aria-hidden="true" className={cn("size-4 shrink-0", group.expanded && "rotate-180")} />
              </button>
              <ul id={region} hidden={!group.expanded} className="divide-y divide-border border-t border-border">{entries}</ul>
            </li>;
          })}
          {!loading && !items.length ? <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("marketNotifications.empty")}</li> : null}
        </ul>
        {cursor ? (
          <button type="button" disabled={loading} onClick={() => void load({ cursor })}
            className="flex min-h-11 w-full items-center justify-center gap-2 text-xs text-slate-600 hover:text-slate-900 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {loading && <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" aria-hidden="true" />}
            {t("account.notifications.historyLoadMore")}
          </button>
        ) : null}
        </div>
        <div className="border-t border-border px-3 py-1">
          <Link href={DASHBOARD_ACCOUNT_NOTIFICATIONS_PATH} onClick={() => { openRef.current = false; setOpen(false); }}
            className="inline-flex h-9 items-center gap-1.5 rounded-lg px-1 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            <Settings2 className="size-3.5" aria-hidden="true" />
            {t("account.nav.notifications")}
          </Link>
        </div>
      </div>
    </div>
  );
}
