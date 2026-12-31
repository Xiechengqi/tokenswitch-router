"use client";

import { Badge } from "@heroui/react";
import { Loader2, MessageCircle } from "lucide-react";
import * as React from "react";
import { createPortal } from "react-dom";
import {
  CLOSED_POLL_MS,
  CHAT_REMINDERS_MUTED_KEY,
  LIST_POLL_MS,
  chatButtonPosition,
  clearRecentChatLocalCache,
  readAnonymousVisits,
  sortRooms,
  unreadByInstallationMap,
  upsertAnonymousVisit,
} from "@/components/chat/client-chat-helpers";
import { useAuth } from "@/components/auth/auth-provider";
import { CONSOLE_DOCK_RESERVED_HEIGHT, useClientConsole } from "@/components/dashboard/client-console/client-console-manager";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { lazyModule } from "@/components/common/lazy-module";
import type { ClientChatDock as ClientChatDockComponent } from "@/components/chat/client-chat-dock";
import {
  getClientChatRoom,
  getVisitedClientChatRooms,
  importClientChatVisits,
  lookupClientChatRooms,
  markClientChatRead,
  removeClientChatVisit,
  recordClientChatVisit,
} from "@/lib/api";
import type { ClientChatRoom } from "@/lib/types";
import { usePersistentState } from "@/lib/use-persistent-state";

type ClientChatDockProps = React.ComponentProps<typeof ClientChatDockComponent>;
const [LazyClientChatDock] = lazyModule<ClientChatDockProps>(async () =>
  (await import("@/components/chat/client-chat-dock")).ClientChatDock, { regions: ["clients"] });

type ClientChatContextValue = {
  openChat: (installationId: string) => Promise<void>;
  openClientChat: (installationId: string) => Promise<void>;
  unreadByInstallation: Map<string, number>;
};

const ClientChatContext = React.createContext<ClientChatContextValue | null>(null);

export function ClientChatProvider({ children }: { children: React.ReactNode }) {
  const { session } = useAuth();
  const [open, setOpen] = React.useState(false);
  const [selectedRoom, setSelectedRoom] = React.useState<ClientChatRoom | null>(null);
  const [opening, setOpening] = React.useState(false);
  const [rooms, setRooms] = React.useState<ClientChatRoom[]>([]);
  const [totalUnread, setTotalUnread] = React.useState(0);
  const [listLoading, setListLoading] = React.useState(false);
  const [markingAllRead, setMarkingAllRead] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [remindersMuted, setRemindersMuted, remindersMutedHydrated] = usePersistentState(
    CHAT_REMINDERS_MUTED_KEY,
    false,
  );
  const importedSessionRef = React.useRef<string | null>(null);
  const openRequestRef = React.useRef(0);
  const openedDeepLinkRef = React.useRef<string | null>(null);
  const roomsLoadedRef = React.useRef(false);

  const showUnreadReminders = remindersMutedHydrated && !remindersMuted;
  const unreadByInstallation = React.useMemo(
    () => (showUnreadReminders ? unreadByInstallationMap(rooms) : new Map<string, number>()),
    [rooms, showUnreadReminders],
  );

  const loadRooms = React.useCallback(
    async (signal?: AbortSignal) => {
      if (session?.authenticated) {
        const response = await getVisitedClientChatRooms(signal);
        setRooms(sortRooms(response.rooms));
        setTotalUnread(response.totalUnread);
        roomsLoadedRef.current = true;
        return;
      }
      const visits = readAnonymousVisits();
      if (!visits.length) {
        setRooms([]);
        setTotalUnread(0);
        roomsLoadedRef.current = true;
        return;
      }
      const response = await lookupClientChatRooms(visits, signal);
      const nextRooms = sortRooms(response.rooms);
      setRooms(nextRooms);
      setTotalUnread(nextRooms.reduce((sum, room) => sum + room.unreadCount, 0));
      roomsLoadedRef.current = true;
    },
    [session?.authenticated],
  );

  const loadUnread = React.useCallback(
    async (signal?: AbortSignal) => {
      await loadRooms(signal);
    },
    [loadRooms],
  );

  const openClientChat = React.useCallback(
    async (installationId: string) => {
      openedDeepLinkRef.current = installationId;
      const requestId = ++openRequestRef.current;
      setOpening(true);
      setError(null);
      try {
        const room = await getClientChatRoom(installationId);
        if (openRequestRef.current !== requestId) return;
        if (session?.authenticated) await recordClientChatVisit(room.id);
        else upsertAnonymousVisit(installationId);
        if (openRequestRef.current !== requestId) return;
        setSelectedRoom(room);
        setOpen(true);
        const url = new URL(window.location.href);
        url.searchParams.set("chat", installationId);
        window.history.replaceState(window.history.state, "", url);
      } catch (cause) {
        if (openRequestRef.current !== requestId) return;
        setError(cause instanceof Error ? cause.message : String(cause));
        setSelectedRoom(null);
        setOpen(true);
      } finally {
        if (openRequestRef.current === requestId) setOpening(false);
      }
    },
    [session?.authenticated],
  );

  const openList = React.useCallback(() => {
    openRequestRef.current += 1;
    openedDeepLinkRef.current = null;
    setOpening(false);
    setSelectedRoom(null);
    setOpen(true);
    setError(null);
    const url = new URL(window.location.href);
    url.searchParams.delete("chat");
    window.history.replaceState(window.history.state, "", url);
  }, []);

  const backToList = React.useCallback(() => {
    setSelectedRoom(null);
    const url = new URL(window.location.href);
    url.searchParams.delete("chat");
    window.history.replaceState(window.history.state, "", url);
  }, []);

  const refreshRooms = React.useCallback(() => {
    void loadRooms().catch(console.error);
  }, [loadRooms]);

  const markAllRead = React.useCallback(async () => {
    const unreadRooms = rooms.filter((room) => room.unreadCount > 0 && room.latestSeq > 0);
    if (!unreadRooms.length || markingAllRead) return;
    setMarkingAllRead(true);
    setRooms((current) => current.map((room) => (room.unreadCount > 0 ? { ...room, unreadCount: 0 } : room)));
    setTotalUnread(0);
    try {
      if (session?.authenticated) {
        const results = await Promise.allSettled(
          unreadRooms.map((room) => markClientChatRead(room.id, room.latestSeq)),
        );
        for (const result of results) {
          if (result.status === "rejected") console.error(result.reason);
        }
      } else {
        for (const room of unreadRooms) {
          upsertAnonymousVisit(room.installationId, room.latestSeq);
        }
      }
      await loadRooms();
    } catch (cause) {
      console.error(cause);
      void loadRooms().catch(console.error);
    } finally {
      setMarkingAllRead(false);
    }
  }, [loadRooms, markingAllRead, rooms, session?.authenticated]);

  const removeFromRecent = React.useCallback(
    async (room: ClientChatRoom) => {
      clearRecentChatLocalCache(room);
      setRooms((current) => current.filter((item) => item.id !== room.id));
      setTotalUnread((current) => Math.max(0, current - room.unreadCount));
      if (selectedRoom?.id === room.id) {
        backToList();
      }
      if (openedDeepLinkRef.current === room.installationId) {
        openedDeepLinkRef.current = null;
      }
      try {
        if (session?.authenticated) {
          await removeClientChatVisit(room.id);
        }
      } catch (cause) {
        console.error(cause);
        void loadRooms().catch(console.error);
      }
    },
    [backToList, loadRooms, selectedRoom?.id, session?.authenticated],
  );

  const minimize = React.useCallback(() => {
    setOpen(false);
  }, []);

  const close = React.useCallback(() => {
    openRequestRef.current += 1;
    openedDeepLinkRef.current = null;
    setOpening(false);
    setOpen(false);
    setSelectedRoom(null);
    const url = new URL(window.location.href);
    url.searchParams.delete("chat");
    window.history.replaceState(window.history.state, "", url);
  }, []);

  const handleFabClick = React.useCallback(() => {
    if (selectedRoom) {
      setOpen(true);
      return;
    }
    setListLoading(!roomsLoadedRef.current);
    openList();
    if (!roomsLoadedRef.current) {
      void loadRooms()
        .catch((cause) => setError(cause instanceof Error ? cause.message : String(cause)))
        .finally(() => setListLoading(false));
    } else {
      setListLoading(false);
    }
  }, [loadRooms, openList, selectedRoom]);

  React.useEffect(() => {
    const url = new URL(window.location.href);
    const installationId = url.searchParams.get("chat");
    if (installationId && openedDeepLinkRef.current !== installationId) {
      void openClientChat(installationId);
    }
  }, [openClientChat]);

  React.useEffect(() => {
    if (!session?.authenticated || !session.user?.id) {
      importedSessionRef.current = null;
      return;
    }
    if (importedSessionRef.current === session.user.id) return;
    importedSessionRef.current = session.user.id;
    const anonymous = readAnonymousVisits();
    if (!anonymous.length) return;
    void importClientChatVisits(
      anonymous.map(({ installationId, lastReadSeq }) => ({ installationId, lastReadSeq })),
    )
      .then(() => {
        localStorage.removeItem("tokenswitch_router_chat_anon_visits_v1");
        return loadRooms();
      })
      .catch(() => {
        importedSessionRef.current = null;
      });
  }, [loadRooms, session?.authenticated, session?.user?.id]);

  React.useEffect(() => {
    const controller = new AbortController();
    const load = open && !selectedRoom ? loadRooms : loadUnread;
    void load(controller.signal).catch((cause) => {
      if (!controller.signal.aborted) console.error(cause);
    });
    const interval = window.setInterval(
      () => void load().catch(console.error),
      open && !selectedRoom ? LIST_POLL_MS : CLOSED_POLL_MS,
    );
    return () => {
      controller.abort();
      window.clearInterval(interval);
    };
  }, [loadRooms, loadUnread, open, selectedRoom]);

  const context = React.useMemo(
    () => ({
      openChat: openClientChat,
      openClientChat,
      unreadByInstallation,
    }),
    [openClientChat, unreadByInstallation],
  );

  return (
    <ClientChatContext.Provider value={context}>
      {children}
      <ChatButtons
        open={open}
        opening={opening}
        totalUnread={totalUnread}
        showUnreadReminders={showUnreadReminders}
        onClick={handleFabClick}
      />
      {open ? (
        <LazyClientChatDock
          opening={opening}
          rooms={rooms}
          totalUnread={totalUnread}
          remindersMuted={remindersMuted}
          selectedRoom={selectedRoom}
          listLoading={listLoading}
          markingAllRead={markingAllRead}
          error={error}
          onSelectRoom={(room) => void openClientChat(room.installationId)}
          onOpenInstallation={(installationId) => void openClientChat(installationId)}
          onRoomChange={setSelectedRoom}
          onRoomsRefresh={refreshRooms}
          onMarkAllRead={() => void markAllRead()}
          onRemindersMutedChange={setRemindersMuted}
          onBackToList={backToList}
          onMinimize={minimize}
          onClose={close}
          onRemoveRecent={(room) => void removeFromRecent(room)}
        />
      ) : null}
    </ClientChatContext.Provider>
  );
}

function ChatButtons({ open, opening, totalUnread, showUnreadReminders, onClick }: {
  open: boolean;
  opening: boolean;
  totalUnread: number;
  showUnreadReminders: boolean;
  onClick: () => void;
}) {
  const { t } = useLocaleText();
  const { dockVisible } = useClientConsole();
  const dockBottom = dockVisible ? CONSOLE_DOCK_RESERVED_HEIGHT + 12 : 80;
  const [slot, setSlot] = React.useState<HTMLElement | null>(null);
  const header = React.useRef<HTMLButtonElement>(null);
  const floating = React.useRef<HTMLButtonElement>(null);
  const restoreFocus = React.useRef(false);

  React.useLayoutEffect(() => { setSlot(document.getElementById("client-chat-slot")); }, []);
  React.useEffect(() => {
    if (open || !restoreFocus.current) return;
    restoreFocus.current = false;
    // The viewport may have crossed lg while the panel was open.
    const button = header.current?.getClientRects().length ? header.current : floating.current;
    button?.focus();
  }, [open]);

  if (open) return null;

  const unread = showUnreadReminders && totalUnread > 0;
  const unreadLabel = t("chat.unread", { count: totalUnread });
  const count = totalUnread > 99 ? "99+" : totalUnread;
  function trigger(place: "header" | "floating") {
    const mobile = place === "header";
    const button = (
      <button
        ref={mobile ? header : floating}
        type="button"
        onClick={() => { restoreFocus.current = true; onClick(); }}
        aria-label={t("chat.open")}
        aria-describedby={mobile && unread ? "header-chat-unread" : undefined}
        className={mobile
          ? "inline-flex size-11 items-center justify-center rounded-md text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-700 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring"
          : "flex h-11 w-11 items-center justify-center rounded-full border border-white/60 bg-white/85 text-slate-600 shadow-lg backdrop-blur-md transition hover:border-primary/30 hover:text-primary"}
      >
        {opening ? <Loader2 className="h-[18px] w-[18px] animate-spin" /> : <MessageCircle className="h-[18px] w-[18px]" />}
      </button>
    );
    return (
      <div className={chatButtonPosition(place)} data-client-chat-dock
        style={mobile ? undefined : { bottom: `calc(${dockBottom}px + var(--page-bottom-bar-h, 0px))` }}>
        {!unread ? button : mobile ? (
          <Badge.Anchor>
            {button}
            <Badge id="header-chat-unread" color="danger" size="sm" aria-label={unreadLabel} className="pointer-events-none top-1 right-1">{count}</Badge>
          </Badge.Anchor>
        ) : (
          <Badge color="danger" aria-label={unreadLabel}>
            <Badge.Anchor>{button}</Badge.Anchor>
            <Badge.Label>{count}</Badge.Label>
          </Badge>
        )}
      </div>
    );
  }
  return (
    <>
      {slot && createPortal(trigger("header"), slot)}
      {trigger("floating")}
    </>
  );
}

export function useClientChat() {
  const context = React.useContext(ClientChatContext);
  if (!context) throw new Error("useClientChat must be used inside ClientChatProvider");
  return context;
}
