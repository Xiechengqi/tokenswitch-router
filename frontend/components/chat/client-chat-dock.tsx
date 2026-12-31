"use client";

import { Button, Tooltip } from "@heroui/react";
import { Bell, BellOff, Loader2, X } from "lucide-react";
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
  opening,
  rooms,
  totalUnread,
  remindersMuted,
  selectedRoom,
  listLoading,
  markingAllRead,
  error,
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
  opening: boolean;
  rooms: ClientChatRoom[];
  totalUnread: number;
  remindersMuted: boolean;
  selectedRoom: ClientChatRoom | null;
  listLoading: boolean;
  markingAllRead: boolean;
  error: string | null;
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
  // A snapshot kept from an earlier Clients visit would show frozen status.
  const selectedClient = selectedRoom && !stale
    ? findDashboardClient(data?.clients, selectedRoom.installationId)
    : undefined;

  React.useEffect(() => {
    const previous = document.activeElement;
    panelRef.current?.focus({ preventScroll: true });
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
      if (previous instanceof HTMLElement && previous !== document.body) previous.focus();
    };
  }, [onClose, onMinimize]);

  return (
    <div
      ref={panelRef}
      role="dialog"
      tabIndex={-1}
      aria-modal="true"
      aria-labelledby="client-chat-title"
      className="fixed right-2 bottom-0 left-2 z-[60] flex h-[min(640px,calc(100dvh-72px))] flex-col overflow-hidden rounded-lg border border-slate-200 bg-white pb-[env(safe-area-inset-bottom)] shadow-2xl focus-visible:outline-offset-[-2px] lg:right-5 lg:bottom-[var(--chat-bottom)] lg:left-auto lg:z-40 lg:h-[min(640px,calc(100vh-6rem))] lg:w-[min(420px,calc(100vw-2rem))] lg:pb-0"
      style={{ "--chat-bottom": `${dockBottom}px` } as React.CSSProperties}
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
