"use client";

import * as React from "react";
import {
  type ConsoleWindow,
  consoleWindowKindLabelKey,
} from "@/components/dashboard/client-console/client-console-manager";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useClientFrame } from "./use-client-frame";

const FRAME_SANDBOX = "allow-downloads allow-forms allow-modals allow-popups allow-same-origin allow-scripts";

export function ClientConsoleIframe({ window, paused = false }: { window: Pick<ConsoleWindow, "id" | "clientId" | "kind" | "url" | "title" | "reloadKey">; paused?: boolean }) {
  const { t } = useLocaleText();
  const frameRef = React.useRef<HTMLIFrameElement>(null);
  const src = useClientFrame(frameRef, window);

  // A provider's Cross-Origin-Opener-Policy can reject a sign-in tab that inherits the console sandbox.
  const sandbox = window.kind === "console" ? `${FRAME_SANDBOX} allow-popups-to-escape-sandbox` : FRAME_SANDBOX;
  return (
    <iframe
      key={`${window.id}-${window.reloadKey}`}
      ref={frameRef}
      src={src}
      title={`${t(consoleWindowKindLabelKey(window.kind))} ${window.title}`}
      className="h-full w-full rounded-xl border-0 bg-white"
      allow="clipboard-read; clipboard-write"
      sandbox={sandbox}
      referrerPolicy="same-origin"
      aria-hidden={paused}
      tabIndex={paused ? -1 : undefined}
      style={paused ? { contentVisibility: "hidden" } : undefined}
    />
  );
}
