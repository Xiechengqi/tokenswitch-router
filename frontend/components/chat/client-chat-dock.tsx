"use client";

import { Badge, Button, Tooltip } from "@heroui/react";
import { Bell, BellOff, Loader2, MessageCircle, X } from "lucide-react";
import * as React from "react";
import {
  findDashboardClient,
} from "@/components/chat/client-chat-helpers";
import { ClientChatRoomHeader } from "@/components/chat/client-chat-room-header";
import { ClientChatRoomList } from "@/components/chat/client-chat-room-list";
import { ClientChatRoomPanel } from "@/components/chat/client-chat-room-panel";
import { useDashboardData } from "@/components/dashboard/dashboard-data";
import {
  CONSOLE_DOCK_RESERVED_HEIGHT,
  useClientConsole,
} from "@/components/dashboard/client-console/client-console-manager";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { ClientChatRoom } from "@/lib/types";

const CHAT_DOCK_BASE_BOTTOM = 80;
const CHAT_DOCK_CONSOLE_GAP = 12;

function useChatDockBottom() {
  const { dockVisible } = useClientConsole();
  return dockVisible ? CONSOLE_DOCK_RESERVED_HEIGHT + CHAT_DOCK_CONSOLE_GAP : CHAT_DOCK_BASE_BOTTOM;
}

export function ClientChatDock({
  open,
  opening,
  rooms,
  totalUnread,
  showUnreadReminders,
  remindersMuted,
  selectedRoom,
  listLoading,
  markingAllRead,
  error,
  onFabClick,
  onSelectRoom,
  onOpenInstallation,
  onRoomChange,
  onRoomsRefresh,
  onMarkAllRead,
  onRemindersMutedChange,
  onBackToList,
  onMinimize,
  onClose,
  onRemoveRecent,
}: {
  open: boolean;
  opening: boolean;
  rooms: ClientChatRoom[];
  totalUnread: number;
  showUnreadReminders: boolean;
  remindersMuted: boolean;
  selectedRoom: ClientChatRoom | null;
  listLoading: boolean;
  markingAllRead: boolean;
  error: string | null;
  onFabClick: () => void;
  onSelectRoom: (room: ClientChatRoom) => void;
  onOpenInstallation: (installationId: string) => void;
  onRoomChange: (room: ClientChatRoom) => void;
  onRoomsRefresh: () => void;
  onMarkAllRead: () => void;
  onRemindersMutedChange: (muted: boolean) => void;
  onBackToList: () => void;
  onMinimize: () => void;
  onClose: () => void;
  onRemoveRecent: (room: ClientChatRoom) => void;
}) {
  const { t } = useLocaleText();
  const { data, stale } = useDashboardData();
  const dockBottom = useChatDockBottom();
  const panelRef = React.useRef<HTMLDivElement | null>(null);
  const previousFocusRef = React.useRef<HTMLElement | null>(null);
  // A snapshot kept from an earlier Clients visit would show frozen status.
  const selectedClient = selectedRoom && !stale
    ? findDashboardClient(data?.clients, selectedRoom.installationId)
    : undefined;

  React.useEffect(() => {
    if (!open) return;
    previousFocusRef.current = document.activeElement as HTMLElement | null;
    const handlePointer = (event: PointerEvent) => {
      if (!(event.target instanceof Element) || panelRef.current?.contains(event.target)) return;
      if (event.target.closest("[role='dialog']") || event.target.closest("[data-rac]")) return;
      if (event.target.closest("[data-client-chat-dock]")) return;
      onMinimize();
    };
    const handleKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("pointerdown", handlePointer);
    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("pointerdown", handlePointer);
      document.removeEventListener("keydown", handleKey);
      previousFocusRef.current?.focus?.();
      previousFocusRef.current = null;
    };
  }, [onClose, onMinimize, open]);

  const dockStyle = { bottom: dockBottom };

  if (!open) {
    const button = (
      <button
        type="button"
        onClick={onFabClick}
        aria-label={t("chat.open")}
        className="flex h-11 w-11 items-center justify-center rounded-full border border-white/60 bg-white/85 text-slate-600 shadow-lg backdrop-blur-md transition hover:border-primary/30 hover:text-primary"
      >
        {opening ? <Loader2 className="h-[18px] w-[18px] animate-spin" /> : <MessageCircle className="h-[18px] w-[18px]" />}
      </button>
    );
    return (
      // On narrow screens a page's own bottom bar pushes the button up, off its actions.
      <div className="fixed right-5 z-40" style={{ bottom: `calc(${dockBottom}px + var(--page-bottom-bar-h, 0px))` }} data-client-chat-dock>
        {showUnreadReminders && totalUnread > 0 ? (
          <Badge color="danger" aria-label={t("chat.unread", { count: totalUnread })}>
            <Badge.Anchor>{button}</Badge.Anchor>
            <Badge.Label>{totalUnread > 99 ? "99+" : totalUnread}</Badge.Label>
          </Badge>
        ) : (
          button
        )}
      </div>
    );
  }

  return (
    <div
      ref={panelRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby="client-chat-title"
      className="fixed right-5 z-40 flex h-[min(640px,calc(100vh-6rem))] w-[min(420px,calc(100vw-2rem))] flex-col overflow-hidden rounded-lg border border-slate-200 bg-white shadow-2xl"
      style={dockStyle}
      data-client-chat-dock
    >
      {selectedRoom ? (
        <ClientChatRoomHeader room={selectedRoom} client={selectedClient} onBack={onBackToList} onClose={onClose} />
      ) : (
        <header className="flex h-14 shrink-0 items-center gap-2 border-b border-slate-200 px-3">
          <div className="min-w-0 flex-1">
            <h2 id="client-chat-title" className="truncate text-sm font-semibold text-slate-900">
              {t("chat.title")}
            </h2>
            <p className="truncate text-[11px] text-slate-500">{t("chat.subtitle")}</p>
          </div>
          <Tooltip>
            <Tooltip.Trigger>
              <Button
                isIconOnly
                variant="ghost"
                size="sm"
                className="rounded-md"
                onClick={() => onRemindersMutedChange(!remindersMuted)}
                aria-label={t(remindersMuted ? "chat.unmuteReminders" : "chat.muteReminders")}
                aria-pressed={remindersMuted}
              >
                {remindersMuted ? <BellOff className="h-4 w-4" /> : <Bell className="h-4 w-4" />}
              </Button>
            </Tooltip.Trigger>
            <Tooltip.Content>{t(remindersMuted ? "chat.unmuteReminders" : "chat.muteReminders")}</Tooltip.Content>
          </Tooltip>
          {totalUnread > 0 || markingAllRead ? (
            <Button
              variant="ghost"
              size="sm"
              className="h-8 shrink-0 rounded-md px-2 text-xs font-medium text-slate-600"
              onClick={onMarkAllRead}
              isDisabled={markingAllRead}
              aria-label={t("chat.markAllRead")}
            >
              {markingAllRead ? <Loader2 className="mr-1 h-3.5 w-3.5 animate-spin" aria-hidden /> : null}
              {t("chat.markAllRead")}
            </Button>
          ) : null}
          <Button isIconOnly variant="ghost" size="sm" className="rounded-md" onClick={onClose} aria-label={t("chat.close")}>
            <X className="h-4 w-4" />
          </Button>
        </header>
      )}
      {selectedRoom ? (
        <ClientChatRoomPanel room={selectedRoom} onRoomUpdate={onRoomChange} onRoomsRefresh={onRoomsRefresh} />
      ) : (
        <ClientChatRoomList
          rooms={rooms}
          clients={data?.clients || []}
          loading={listLoading || opening}
          error={error}
          onSelectRoom={onSelectRoom}
          onOpenInstallation={onOpenInstallation}
          onRemoveRecent={onRemoveRecent}
        />
      )}
    </div>
  );
}
