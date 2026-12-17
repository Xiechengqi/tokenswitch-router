"use client";

import { workspaceEntry } from "@/lib/client-workspace";
import * as React from "react";
import {
  type ConsoleWindow,
  consoleWindowKindLabelKey,
} from "@/components/dashboard/client-console/client-console-manager";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useClientFrame } from "./use-client-frame";

const FRAME_SANDBOX = "allow-downloads allow-forms allow-modals allow-popups allow-same-origin allow-scripts";

export function ClientConsoleIframe({ window, paused = false }: { window: Pick<ConsoleWindow, "id" | "tenant" | "clientId" | "kind" | "url" | "title" | "reloadKey">; paused?: boolean }) {
  const { t } = useLocaleText();
  const frameRef = React.useRef<HTMLIFrameElement>(null);
  const [status, report] = React.useState<"waiting" | "ready" | "failed" | "legacy">("waiting");
  const [attempt, retry] = React.useReducer(n => n + 1, 0);
  const src = useClientFrame(frameRef, { ...window, reloadKey: window.reloadKey + attempt }, window.tenant ? report : undefined);

  // A provider's Cross-Origin-Opener-Policy can reject a sign-in tab that inherits the console sandbox.
  const sandbox = window.kind === "console" ? `${FRAME_SANDBOX} allow-popups-to-escape-sandbox` : FRAME_SANDBOX;
  return (
    <div className="flex h-full min-h-0 flex-col" data-workspace-login={window.tenant ? status : undefined}>
    {window.tenant && status === "failed" && <div role="alert" className="flex flex-wrap items-center gap-2 bg-amber-50 p-2 text-xs text-amber-950">
      <span>{t("workspace.retryLogin")}</span>
      <button className="underline" type="button" onClick={retry}>{t("common.retry")}</button>
      <a className="underline" href={workspaceEntry(window.clientId)} target="_blank" rel="noopener noreferrer">{t("workspace.newTab")}</a>
    </div>}
    <iframe
      key={`${window.id}-${window.reloadKey}-${attempt}`}
      ref={frameRef}
      src={src}
      title={`${t(consoleWindowKindLabelKey(window.kind))} ${window.title}`}
      className={"min-h-0 w-full flex-1 border-0 "+(window.kind==="terminal"?"bg-transparent":"rounded-xl bg-white")}
      allow="clipboard-read; clipboard-write"
      sandbox={sandbox}
      referrerPolicy="same-origin"
      aria-hidden={paused}
      tabIndex={paused ? -1 : undefined}
      style={paused ? { contentVisibility: "hidden" } : undefined}
    />
    </div>
  );
}
