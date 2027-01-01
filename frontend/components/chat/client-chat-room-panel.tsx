"use client";

import { Button, ScrollShadow, TextArea } from "@heroui/react";
import { Loader2, Send, Trash2 } from "lucide-react";
import * as React from "react";
import { chatSystemEventDetails, chatSystemEventText } from "@/components/chat/chat-system-event";
import {
  DRAFT_PREFIX,
  LocalChatMessage,
  MAX_BODY_LENGTH,
  mergeMessages,
  nextChatCursor,
  upsertAnonymousVisit,
} from "@/components/chat/client-chat-helpers";
import { useAuth } from "@/components/auth/auth-provider";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  deleteClientChatMessage,
  getClientChatMessages,
  getClientChatRoom,
  markClientChatRead,
  postClientChatMessage,
} from "@/lib/api";
import type { ClientChatMessage, ClientChatRoom } from "@/lib/types";
import { cn, formatDateTime, formatRelativeTime } from "@/lib/utils";
import type { MessageKey } from "@/lib/i18n";

const ROOM_POLL_MS = 30_000;

type PendingChatScroll = { roomId: string; signal: AbortSignal | null } & (
  | { kind: "bottom"; focus?: boolean }
  | { kind: "follow"; previousHeight: number }
  | { kind: "prepend"; previousHeight: number; previousTop: number }
);

type ChatScroll = Pick<HTMLElement, "scrollHeight" | "scrollTop" | "clientHeight">;

function followBottom(height: number, top: number, viewport: number) {
  return height - top - viewport < 80;
}

export function chatResizeScrollTop(previousClientHeight: number, scroll: ChatScroll) {
  if (previousClientHeight === scroll.clientHeight || previousClientHeight <= 0 ||
      !followBottom(scroll.scrollHeight, scroll.scrollTop, previousClientHeight)) return null;
  return Math.max(0, scroll.scrollHeight - scroll.clientHeight);
}

export function chatScrollTop(
  pending: PendingChatScroll,
  roomId: string,
  scroll: ChatScroll,
) {
  if (pending.roomId !== roomId || pending.signal?.aborted) return null;
  if (pending.kind === "prepend") {
    // The browser may already have adjusted scrollTop for the inserted rows.
    return Math.max(0, pending.previousTop + (scroll.scrollHeight - pending.previousHeight));
  }
  // Use the old content height but the latest position in case the reader scrolled up.
  if (pending.kind === "follow" && !followBottom(pending.previousHeight, scroll.scrollTop, scroll.clientHeight)) {
    return null;
  }
  return Math.max(0, scroll.scrollHeight - scroll.clientHeight);
}

function renderBodyNodes(body: string, mine: boolean) {
  const URL_RE = /(https?:\/\/[^\s<>"']+)/gi;
  const nodes: React.ReactNode[] = [];
  let cursor = 0;
  let match: RegExpExecArray | null;
  URL_RE.lastIndex = 0;
  while ((match = URL_RE.exec(body)) !== null) {
    if (match.index > cursor) nodes.push(body.slice(cursor, match.index));
    nodes.push(
      <a
        key={`${match.index}-${match[0]}`}
        href={match[0]}
        target="_blank"
        rel="noopener noreferrer nofollow"
        className={cn("underline underline-offset-2", mine ? "text-primary-foreground" : "text-primary")}
      >
        {match[0]}
      </a>,
    );
    cursor = match.index + match[0].length;
  }
  if (cursor < body.length) nodes.push(body.slice(cursor));
  return nodes;
}

function SystemEventBubble({
  message,
  locale,
  t,
}: {
  message: LocalChatMessage;
  locale: string;
  t: (key: MessageKey, values?: Record<string, string | number>) => string;
}) {
  const [expanded, setExpanded] = React.useState(false);
  const details = chatSystemEventDetails(message, t, locale);
  return (
    <article className="flex justify-center py-0.5">
      <div className="w-full max-w-[min(22rem,85%)] px-1 text-center text-[11px] leading-5 text-slate-500">
        <p className="break-words text-slate-600">{chatSystemEventText(message, t, locale)}</p>
        <div className="mt-0.5 flex flex-wrap items-center justify-center gap-x-2 gap-y-0.5">
          <span className="text-[11px] text-muted-foreground" title={formatDateTime(message.createdAt)}>
            {formatRelativeTime(message.createdAt, locale)}
          </span>
          {details.length ? (
            <button
              type="button"
              className="text-[11px] font-medium text-primary hover:underline"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
            >
              {expanded ? t("chat.hideDetails") : t("chat.showDetails")}
            </button>
          ) : null}
        </div>
        {expanded && details.length ? (
          <dl className="mt-1.5 grid grid-cols-[minmax(5rem,auto)_minmax(0,1fr)] gap-x-2 gap-y-1 rounded-md bg-slate-50 px-2.5 py-2 text-left text-[11px]">
            {details.map((detail) => (
              <React.Fragment key={detail.key}>
                <dt className="break-words text-muted-foreground">{detail.label}</dt>
                <dd className="min-w-0 whitespace-pre-wrap break-all text-slate-600">
                  {detail.href ? (
                    <a
                      href={detail.href}
                      target="_blank"
                      rel="noopener noreferrer nofollow"
                      className="text-primary underline underline-offset-2"
                    >
                      {detail.value}
                    </a>
                  ) : (
                    detail.value
                  )}
                </dd>
              </React.Fragment>
            ))}
          </dl>
        ) : null}
      </div>
    </article>
  );
}

function MessageBubble({
  message,
  locale,
  t,
  canDelete,
  onDelete,
  onRetry,
}: {
  message: LocalChatMessage;
  locale: string;
  t: (key: MessageKey, values?: Record<string, string | number>) => string;
  canDelete: boolean;
  onDelete: () => void;
  onRetry: () => void;
}) {
  const mine = message.isMine;
  if (message.authorKind === "system" || message.messageKind === "market_event") {
    return <SystemEventBubble message={message} locale={locale} t={t} />;
  }
  return (
    <article className={cn("group flex min-w-0", mine ? "justify-end" : "justify-start")}>
      <div className={cn("flex max-w-[88%] flex-col", mine ? "items-end" : "items-start")}>
        {!mine ? (
          <div className="mb-0.5 flex items-center gap-1.5 px-0.5 text-[11px] text-muted-foreground">
            <span className="font-medium">{message.authorLabel}</span>
            {canDelete ? (
              <button
                type="button"
                onClick={onDelete}
                className="rounded p-0.5 text-slate-400 opacity-0 transition hover:bg-red-50 hover:text-red-600 group-hover:opacity-100 focus:opacity-100"
                title={t("common.delete")}
                aria-label={t("common.delete")}
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            ) : null}
          </div>
        ) : null}
        <div className="relative">
          {mine && canDelete ? (
            <button
              type="button"
              onClick={onDelete}
              className="absolute -left-8 top-1 rounded p-0.5 text-slate-400 opacity-0 transition hover:bg-red-50 hover:text-red-600 group-hover:opacity-100 focus:opacity-100"
              title={t("common.delete")}
              aria-label={t("common.delete")}
            >
              <Trash2 className="h-3.5 w-3.5" />
            </button>
          ) : null}
          {message.status === "deleted" ? (
            <p className="text-sm italic text-muted-foreground">{t("chat.deleted")}</p>
          ) : (
            <div
              className={cn(
                "rounded-2xl px-3 py-2 text-sm leading-6 shadow-sm",
                mine
                  ? "rounded-br-md bg-primary text-primary-foreground"
                  : "rounded-bl-md border border-slate-200 bg-white text-slate-800",
                message.__failed && "border border-red-200 bg-red-50 text-red-800",
                message.__pending && "opacity-70",
              )}
            >
              <p className="whitespace-pre-wrap break-words">{renderBodyNodes(message.body, mine)}</p>
            </div>
          )}
        </div>
        <span
          className={cn("mt-0.5 px-0.5 text-[11px] text-muted-foreground", mine ? "text-right" : "text-left")}
          title={formatDateTime(message.createdAt)}
        >
          {formatRelativeTime(message.createdAt, locale)}
        </span>
        {message.__failed ? (
          <button type="button" className="mt-0.5 text-xs font-medium text-red-600 hover:underline" onClick={onRetry}>
            {t("chat.pendingFailed")}
          </button>
        ) : null}
      </div>
    </article>
  );
}

export function ClientChatRoomPanel({
  room,
  onRoomUpdate,
  onRoomsRefresh,
}: {
  room: ClientChatRoom;
  onRoomUpdate: (room: ClientChatRoom) => void;
  onRoomsRefresh: () => void;
}) {
  const { session } = useAuth();
  const { t, locale } = useLocaleText();
  const scrollRef = React.useRef<HTMLDivElement | null>(null);
  const pendingScrollRef = React.useRef<PendingChatScroll | null>(null);
  const textareaRef = React.useRef<HTMLTextAreaElement | null>(null);
  const [messages, setMessages] = React.useState<LocalChatMessage[]>([]);
  const [body, setBody] = React.useState("");
  const [loading, setLoading] = React.useState(true);
  const [loadingOlder, setLoadingOlder] = React.useState(false);
  const [hasMore, setHasMore] = React.useState(false);
  const [sending, setSending] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = React.useState<LocalChatMessage | null>(null);
  const [deleting, setDeleting] = React.useState(false);
  const latestSeqRef = React.useRef(0);
  const roomSignalRef = React.useRef<AbortSignal | null>(null);
  const activeRoomIdRef = React.useRef(room.id);
  const sseConnectedRef = React.useRef(false);
  activeRoomIdRef.current = room.id;
  const messageList = Array.isArray(messages) ? messages : [];

  React.useLayoutEffect(() => {
    const pending = pendingScrollRef.current;
    // The initial messages can commit before markRead finishes and the loader disappears.
    if (!pending || loading) return;
    pendingScrollRef.current = null;
    const scroll = scrollRef.current;
    if (!scroll) return;
    const top = chatScrollTop(pending, room.id, scroll);
    if (top === null) return;
    scroll.scrollTop = top;
    if (pending.kind === "bottom" && pending.focus) textareaRef.current?.focus({ preventScroll: true });
  }, [messages, loading, room.id]);

  React.useLayoutEffect(() => {
    const scroll = scrollRef.current;
    if (!scroll || typeof ResizeObserver === "undefined") return;
    let height = scroll.clientHeight;
    const observer = new ResizeObserver(() => {
      const previous = height;
      height = scroll.clientHeight;
      if (activeRoomIdRef.current !== room.id || pendingScrollRef.current) return;
      const top = chatResizeScrollTop(previous, scroll);
      if (top !== null) scroll.scrollTop = top;
    });
    observer.observe(scroll);
    return () => observer.disconnect();
  }, [room.id]);

  const markRead = React.useCallback(
    async (latestSeq: number) => {
      if (latestSeq <= 0) return;
      if (session?.authenticated) await markClientChatRead(room.id, latestSeq);
      else upsertAnonymousVisit(room.installationId, latestSeq);
      onRoomsRefresh();
    },
    [onRoomsRefresh, room.id, room.installationId, session?.authenticated],
  );

  const pullAfter = React.useCallback(
    async (signal: AbortSignal) => {
      let cursor = latestSeqRef.current;
      let incoming: ClientChatMessage[] = [];
      for (let page = 0; page < 10; page += 1) {
        const response = await getClientChatMessages(room.id, {
          afterSeq: cursor,
          limit: 100,
          signal,
        });
        if (signal.aborted || activeRoomIdRef.current !== room.id) return;
        const pageMessages = Array.isArray(response.messages) ? response.messages : [];
        incoming = mergeMessages(incoming, pageMessages);
        const nextCursor = nextChatCursor(cursor, response, "after");
        if (nextCursor <= cursor) break;
        cursor = nextCursor;
        if (!response.hasMore) break;
      }
      if (cursor > latestSeqRef.current) {
        latestSeqRef.current = cursor;
        void markRead(cursor).catch(console.error);
      }
      if (!incoming.length) return;
      const scroll = scrollRef.current;
      if (scroll && !pendingScrollRef.current) {
        pendingScrollRef.current = { kind: "follow", roomId: room.id, signal, previousHeight: scroll.scrollHeight };
      }
      setMessages((current) => mergeMessages(current, incoming));
    },
    [markRead, room.id],
  );

  React.useEffect(() => {
    try {
      setBody(localStorage.getItem(`${DRAFT_PREFIX}${room.id}`) || "");
    } catch {
      setBody("");
    }
    setMessages([]);
    setLoading(true);
    setLoadingOlder(false);
    setHasMore(false);
    setError(null);
    const controller = new AbortController();
    roomSignalRef.current = controller.signal;
    void getClientChatMessages(room.id, { limit: 50, signal: controller.signal })
      .then((response) => {
        if (controller.signal.aborted || activeRoomIdRef.current !== room.id) return;
        pendingScrollRef.current = { kind: "bottom", roomId: room.id, signal: controller.signal, focus: true };
        setMessages(Array.isArray(response.messages) ? response.messages : []);
        setHasMore(response.hasMore && !!response.messages?.length);
        latestSeqRef.current = nextChatCursor(latestSeqRef.current, response, "latest");
        return markRead(latestSeqRef.current);
      })
      .catch((cause) => {
        if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false);
      });
    return () => {
      controller.abort();
      pendingScrollRef.current = null;
    };
  }, [markRead, room.id]);

  React.useEffect(() => {
    const id = window.setTimeout(() => {
      try {
        if (body) localStorage.setItem(`${DRAFT_PREFIX}${room.id}`, body);
        else localStorage.removeItem(`${DRAFT_PREFIX}${room.id}`);
      } catch {
        // Optional.
      }
    }, 200);
    return () => window.clearTimeout(id);
  }, [body, room.id]);

  React.useEffect(() => {
    if (loading || typeof window === "undefined" || typeof EventSource === "undefined") return;
    const controller = new AbortController();
    const source = new EventSource(
      `/v1/chat/rooms/${encodeURIComponent(room.id)}/stream?afterSeq=${latestSeqRef.current}`,
    );
    sseConnectedRef.current = true;
    const onUpdate = () => {
      void pullAfter(controller.signal).catch((cause) => {
        if (!controller.signal.aborted) console.error(cause);
      });
    };
    source.addEventListener("update", onUpdate);
    source.addEventListener("ready", onUpdate);
    source.onerror = () => {
      sseConnectedRef.current = false;
    };
    return () => {
      controller.abort();
      sseConnectedRef.current = false;
      source.removeEventListener("update", onUpdate);
      source.removeEventListener("ready", onUpdate);
      source.close();
    };
  }, [loading, pullAfter, room.id]);

  React.useEffect(() => {
    if (loading) return;
    const controller = new AbortController();
    let inFlight = false;
    let pollCount = 0;
    const poll = async () => {
      if (inFlight || controller.signal.aborted) return;
      inFlight = true;
      try {
        if (!sseConnectedRef.current) await pullAfter(controller.signal);
        pollCount += 1;
        if (pollCount % 4 === 0 && !controller.signal.aborted) {
          const latestRoom = await getClientChatRoom(room.installationId, controller.signal);
          if (!controller.signal.aborted) onRoomUpdate(latestRoom);
        }
      } catch (cause) {
        if (!controller.signal.aborted) console.error(cause);
      } finally {
        inFlight = false;
      }
    };
    const interval = window.setInterval(() => void poll(), ROOM_POLL_MS);
    return () => {
      controller.abort();
      window.clearInterval(interval);
    };
  }, [loading, onRoomUpdate, pullAfter, room.id, room.installationId]);

  async function loadOlder() {
    const firstSeq = messageList.find((message) => !message.__pending)?.seq;
    const signal = roomSignalRef.current;
    if (!firstSeq || loadingOlder || !signal || signal.aborted) return;
    const roomId = room.id;
    setLoadingOlder(true);
    try {
      const response = await getClientChatMessages(roomId, { beforeSeq: firstSeq, limit: 50, signal });
      if (signal.aborted || activeRoomIdRef.current !== roomId) return;
      const scroll = scrollRef.current;
      if (scroll) {
        pendingScrollRef.current = {
          kind: "prepend", roomId, signal, previousHeight: scroll.scrollHeight, previousTop: scroll.scrollTop,
        };
      }
      setMessages((current) => mergeMessages(response.messages || [], current));
      setHasMore(response.hasMore && !!response.messages?.length);
    } catch (cause) {
      if (!signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (!signal.aborted) setLoadingOlder(false);
    }
  }

  async function send(retryMessage?: LocalChatMessage) {
    const normalized = (retryMessage?.body || body).trim();
    if (!normalized || sending || !room.canPost || !session?.authenticated) return;
    if (Array.from(normalized).length > MAX_BODY_LENGTH) {
      setError(t("chat.overLimit", { count: MAX_BODY_LENGTH }));
      return;
    }
    setSending(true);
    setError(null);
    const roomId = room.id;
    const signal = roomSignalRef.current;
    const clientMessageId = retryMessage?.clientMessageId || crypto.randomUUID();
    const optimisticId = retryMessage?.id || `pending-${clientMessageId}`;
    const optimistic: LocalChatMessage = {
      id: optimisticId,
      seq: retryMessage?.seq || latestSeqRef.current + 1,
      body: normalized,
      authorLabel: session.user?.email?.split("@")[0] || t("chat.you"),
      authorKind: "user",
      messageKind: "text",
      isMine: true,
      status: "visible",
      createdAt: new Date().toISOString(),
      __pending: true,
      clientMessageId,
    };
    pendingScrollRef.current = { kind: "bottom", roomId, signal };
    if (!retryMessage) {
      setMessages((current) => mergeMessages(current, [optimistic]));
      setBody("");
    } else {
      setMessages((current) =>
        current.map((message) =>
          message.id === optimisticId ? { ...message, __pending: true, __failed: false } : message,
        ),
      );
    }
    try {
      const message = await postClientChatMessage(roomId, normalized, clientMessageId);
      try {
        localStorage.removeItem(`${DRAFT_PREFIX}${roomId}`);
      } catch {
        // Optional.
      }
      if (signal?.aborted || activeRoomIdRef.current !== roomId) {
        onRoomsRefresh();
        return;
      }
      pendingScrollRef.current = { kind: "bottom", roomId, signal, focus: true };
      setMessages((current) =>
        mergeMessages(
          current.filter((item) => item.id !== optimisticId),
          [message],
        ),
      );
      latestSeqRef.current = Math.max(latestSeqRef.current, message.seq);
      await markRead(latestSeqRef.current);
    } catch (cause) {
      setMessages((current) =>
        current.map((message) =>
          message.id === optimisticId ? { ...message, __pending: false, __failed: true } : message,
        ),
      );
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSending(false);
    }
  }

  async function confirmDelete() {
    if (!deleteTarget) return;
    const roomId = room.id;
    setDeleting(true);
    try {
      const deleted = await deleteClientChatMessage(deleteTarget.id);
      if (activeRoomIdRef.current !== roomId) return;
      setMessages((current) => mergeMessages(current, [deleted]));
      setDeleteTarget(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setDeleting(false);
    }
  }

  const bodyLength = Array.from(body).length;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <ScrollShadow ref={scrollRef as React.Ref<HTMLDivElement>} className="min-h-0 flex-1 px-3 py-2.5">
        {hasMore ? (
          <div className="mb-2 flex justify-center">
            <Button size="sm" variant="ghost" onClick={() => void loadOlder()} isDisabled={loadingOlder}>
              {loadingOlder ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {t("chat.loadOlder")}
            </Button>
          </div>
        ) : null}
        {loading ? (
          <div className="flex min-h-40 items-center justify-center">
            <Loader2 className="h-5 w-5 animate-spin text-slate-400" />
          </div>
        ) : null}
        <div className="grid gap-2">
          {messageList.map((message) => (
            <MessageBubble
              key={message.id}
              message={message}
              locale={locale}
              t={t}
              canDelete={
                !!session?.isAdmin
                && message.authorKind !== "system"
                && message.status === "visible"
                && !message.__pending
              }
              onDelete={() => setDeleteTarget(message)}
              onRetry={() => void send(message)}
            />
          ))}
          {!loading && !messageList.length ? (
            <p className="py-16 text-center text-sm text-slate-400">{t("chat.noMessages")}</p>
          ) : null}
        </div>
      </ScrollShadow>
      <div className="shrink-0 border-t border-slate-200 bg-slate-50/70 px-3 py-2">
        {error ? <p className="mb-1.5 break-words text-xs text-red-600">{error}</p> : null}
        {(room.status === "archived" && !room.canPost) || (room.readOnly && session?.authenticated) ? (
          <p className="py-1.5 text-center text-xs text-slate-500">{t("chat.archivedReadOnly")}</p>
        ) : !session?.authenticated ? (
          <div className="grid gap-1.5">
            <p className="text-center text-xs leading-5 text-slate-500">{t("chat.loginHint")}</p>
            <Button className="w-full" variant="primary" onClick={() => window.dispatchEvent(new CustomEvent("router-open-login"))}>
              {t("chat.loginToSend")}
            </Button>
          </div>
        ) : (
          <div className="grid gap-1.5">
            {room.status === "archived" ? <p className="text-xs leading-5 text-slate-500">{t("clientTermination.chatHelp")}</p> : null}
            <TextArea
              ref={textareaRef as React.Ref<HTMLTextAreaElement>}
              value={body}
              onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => setBody(event.target.value)}
              onKeyDown={(event: React.KeyboardEvent<HTMLTextAreaElement>) => {
                if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
                  event.preventDefault();
                  void send();
                }
              }}
              placeholder={t("chat.write")}
              className="min-h-14"
            />
            <div className="flex items-center justify-between gap-3">
              <span className={cn("text-xs tabular-nums", bodyLength > MAX_BODY_LENGTH ? "text-red-600" : "text-slate-400")}>
                {bodyLength}/{MAX_BODY_LENGTH}
              </span>
              <Button size="sm" variant="primary" onClick={() => void send()} isDisabled={sending || !body.trim() || bodyLength > MAX_BODY_LENGTH}>
                {sending ? <Loader2 className="h-4 w-4 animate-spin" /> : <Send className="h-4 w-4" />}
                {t("chat.send")}
              </Button>
            </div>
          </div>
        )}
      </div>
      <ConfirmAlertDialog
        open={!!deleteTarget}
        title={t("chat.confirmDeleteTitle")}
        description={t("chat.confirmDelete")}
        confirmLabel={t("common.delete")}
        cancelLabel={t("common.cancel")}
        tone="danger"
        busy={deleting}
        onConfirm={() => void confirmDelete()}
        onOpenChange={(next) => !next && !deleting && setDeleteTarget(null)}
      />
    </div>
  );
}
