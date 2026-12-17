"use client";
import { workspaceEntry } from "@/lib/client-workspace";

import { useWindowBounds } from "./useWindowBounds";
import { ExternalLink, RotateCw, Contrast, Pin, RotateCcw } from "lucide-react";
import { usePathname } from "next/navigation";
import * as React from "react";
import { ClientConsoleIframe } from "@/components/dashboard/client-console/client-console-iframe";
import { ClientConsoleTrafficLights } from "@/components/dashboard/client-console/client-console-traffic-lights";
import {
  CONSOLE_DOCK_RESERVED_HEIGHT,
  type ConsoleWindow,
  consoleWindowKindLabelKey,
  type NormalRect,
  useClientConsole,
} from "@/components/dashboard/client-console/client-console-manager";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DASHBOARD_CLIENTS_PATH, isClientMarketRoute, isClientsRoute } from "@/lib/dashboard-nav";

function useConsoleClickOutsideMinimize({
  enabled,
  windows,
  focusedId,
  minimizeConsole,
}: {
  enabled: boolean;
  windows: ConsoleWindow[];
  focusedId: string | null;
  minimizeConsole: (id: string) => void;
}) {
  React.useEffect(() => {
    if (!enabled) return;

    function shouldIgnoreClickOutside(target: Element) {
      if (target.closest("[data-console-window]")) return true;
      if (target.closest("[data-console-dock]")) return true;
      if (target.closest("[data-board-dock]")) return true;
      if (target.closest("[data-rac]")) return true;
      if (target.closest("[role='dialog']")) return true;
      if (target.closest("[role='alertdialog']")) return true;
      return false;
    }

    function handlePointerDown(event: PointerEvent) {
      const target = event.target;
      if (!(target instanceof Element)) return;
      if (shouldIgnoreClickOutside(target)) return;

      const visible = windows.filter(
        (window) => !window.pinned && window.activated && window.state !== "minimized",
      );
      if (!visible.length) return;

      let id = focusedId;
      if (!id || !visible.some((window) => window.id === id)) {
        id = visible.reduce((best, window) => (!best || window.zIndex > best.zIndex ? window : best)).id;
      }
      minimizeConsole(id);
    }

    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [enabled, focusedId, minimizeConsole, windows]);
}

export function ClientConsoleWindowLayer() {
  const pathname = usePathname() || DASHBOARD_CLIENTS_PATH;
  const onClientsPage = isClientsRoute(pathname);
  const onMarket = isClientMarketRoute(pathname);
  const {
    windows,
    dockVisible,
    focusedId,
    closeConsole,
    minimizeConsole,
    toggleMaximizeConsole,
    focusConsole,
    refreshConsole,
    updateConsoleRect,
  } = useClientConsole();
  const dockOffset = dockVisible ? CONSOLE_DOCK_RESERVED_HEIGHT + 12 : 0;
  const mountedWindows = windows.filter((window) => window.activated);
  const ordered = [...mountedWindows].sort(
    (a, b) => Number(!!a.pinned) - Number(!!b.pinned) || a.zIndex - b.zIndex,
  );

  useConsoleClickOutsideMinimize({
    enabled: onClientsPage || onMarket,
    windows,
    focusedId,
    minimizeConsole,
  });

  return (
    <>
      {mountedWindows.map((window) => (
        <ClientConsoleWindowShell
          key={window.id}
          window={window}
          layer={44 + ordered.indexOf(window)}
          minimized={
            window.state === "minimized" ||
            (!window.pinned && !(onClientsPage || (onMarket && window.tenant)))
          }
          focused={(window.pinned || onClientsPage || onMarket) && window.id === focusedId}
          dockOffset={dockOffset}
          onClose={() => closeConsole(window.id)}
          onMinimize={() => minimizeConsole(window.id)}
          onToggleMaximize={() => toggleMaximizeConsole(window.id)}
          onRefresh={() => refreshConsole(window.id)}
          onFocus={() => focusConsole(window.id)}
          onRectChange={(rect) => updateConsoleRect(window.id, rect)}
        />
      ))}
    </>
  );
}

function ClientConsoleWindowShell({
  window,
  layer,
  minimized,
  focused,
  dockOffset,
  onClose,
  onMinimize,
  onToggleMaximize,
  onRefresh,
  onFocus,
  onRectChange,
}: {
  window: ConsoleWindow;
  layer: number;
  minimized: boolean;
  focused: boolean;
  dockOffset: number;
  onClose: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onRefresh: () => void;
  onFocus: () => void;
  onRectChange: (rect?: NormalRect) => void;
}) {
  const { t } = useLocaleText();
  const maximized = window.state === "maximized";
  const terminal = window.kind === "terminal";
  const { togglePin } = useClientConsole();
  const root = React.useRef<HTMLDivElement>(null);
  const [ready, setReady] = React.useState(false);
  const { area, rect, begin, handles } = useWindowBounds(
    terminal && !window.customRect ? undefined : window.normalRect,
    onRectChange,
    maximized || minimized,
    dockOffset,
  );
  const box = maximized ? area : rect;
  const origin = React.useMemo(() => {
    try {
      return new URL(window.url).origin;
    } catch {
      return null;
    }
  }, [window.url]);
  const send = React.useCallback(
    (type: string) => {
      if (origin && terminal)
        root.current
          ?.querySelector("iframe")
          ?.contentWindow?.postMessage({ type, visible: !minimized }, origin);
    },
    [origin, terminal, minimized],
  );
  React.useEffect(() => {
    if (!terminal || !origin) return;
    const receive = (event: MessageEvent) => {
      if (
        event.origin !== origin ||
        event.source !== root.current?.querySelector("iframe")?.contentWindow ||
        event.data?.type !== "ts-terminal-ready"
      )
        return;
      setReady(true);
      send("ts-terminal-visible");
    };
    globalThis.window.addEventListener("message", receive);
    if (ready) send("ts-terminal-visible");
    return () => globalThis.window.removeEventListener("message", receive);
  }, [origin, send, terminal, ready]);
  React.useEffect(() => {
    setReady(false);
  }, [window.reloadKey, window.url]);
  React.useEffect(() => {
    const frame = root.current?.querySelector("iframe");
    if (minimized && frame === document.activeElement) frame?.blur();
  }, [minimized]);
  const shellClass =
    "light flex flex-col overflow-hidden rounded-2xl border border-slate-300 text-slate-900 shadow-[0_24px_60px_rgba(15,23,42,0.16)] [--foreground:rgb(15,23,42)] [--muted:rgb(100,116,139)] " +
    (terminal ? "bg-transparent" : "bg-white");
  const style: React.CSSProperties = {
    position: "fixed",
    left: box.x,
    top: box.y,
    width: box.width,
    height: box.height,
    zIndex: layer,
    visibility: minimized ? "hidden" : "visible",
    pointerEvents: minimized ? "none" : undefined,
  };
  const tool =
    "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-slate-700 hover:bg-slate-200 focus-visible:ring-2 focus-visible:ring-inset";
  function action(key: "options" | "pin" | "reset", icon: React.ReactNode, run: () => void) {
    const label = t(`dashboard.clientConsole.${key}` as const);
    return (
      <button
        data-no-drag
        type="button"
        className={tool + (key === "pin" && window.pinned ? " bg-sky-100 text-sky-800" : "")}
        title={label}
        aria-label={label}
        aria-pressed={key === "pin" ? !!window.pinned : undefined}
        onClick={run}
      >
        {icon}
      </button>
    );
  }
  return (
    <div
      ref={root}
      data-console-window
      className={`${shellClass} ${focused && !minimized ? "ring-2 ring-primary/20" : ""}`}
      style={style}
      onPointerDown={minimized || focused ? undefined : onFocus}
      role="dialog"
      aria-label={`${t(consoleWindowKindLabelKey(window.kind))} ${window.title}`}
      aria-modal="false"
      aria-hidden={minimized}
    >
      <div
        className="flex touch-none cursor-move select-none items-center gap-1 border-b border-slate-200 bg-slate-50 px-3 py-2"
        onPointerDown={(e) => begin(e)}
        onDoubleClick={(e) => {
          if (!(e.target as Element).closest("[data-no-drag]")) onToggleMaximize();
        }}
      >
        <ClientConsoleTrafficLights
          maximized={maximized}
          onClose={onClose}
          onMinimize={onMinimize}
          onToggleMaximize={onToggleMaximize}
        />
        <div className="min-w-0 flex-1 text-center">
          <div className="inline-flex max-w-full items-center justify-center gap-1">
            <p className="truncate text-[12px] font-medium text-slate-700">{window.title}</p>
            <a
              href={window.tenant ? workspaceEntry(window.clientId) : window.url}
              target="_blank"
              rel="noopener noreferrer"
              data-no-drag
              className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-md text-slate-500 transition-colors hover:bg-slate-200/80 hover:text-slate-800"
              title={t("dashboard.clientFrame.openNewTab")}
              aria-label={t("dashboard.clientFrame.openNewTab")}
              onClick={(event) => event.stopPropagation()}
            >
              <ExternalLink className="h-3 w-3" />
            </a>
          </div>
        </div>
        {terminal && (
          <>
            {ready && action("options", <Contrast size={15} />, () => send("ts-terminal-options"))}
            {action("pin", <Pin size={15} className={window.pinned ? "" : "rotate-45"} />, () =>
              togglePin(window.id),
            )}
            {action("reset", <RotateCcw size={15} />, () => onRectChange())}
          </>
        )}
        <button
          type="button"
          data-no-drag
          onClick={(event) => {
            event.stopPropagation();
            onRefresh();
          }}
          className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-slate-500 transition-colors hover:bg-slate-200/80 hover:text-slate-800"
          aria-label={t("dashboard.clientConsole.refresh")}
          title={t("dashboard.clientConsole.refresh")}
        >
          <RotateCw className="h-3.5 w-3.5" />
        </button>
      </div>

      <div className={terminal ? "min-h-0 flex-1" : "min-h-0 flex-1 bg-slate-50 p-3"}>
        <div
          className={
            terminal ? "h-full" : "h-full overflow-hidden rounded-xl border border-slate-300 bg-white"
          }
        >
          <ClientConsoleIframe window={window} paused={minimized} />
        </div>
      </div>
      {handles}
    </div>
  );
}
