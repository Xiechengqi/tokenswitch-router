"use client";

// How to point one tool at the gateway: its config, ready to copy with the real
// key, and whether a request from it has arrived.
import * as React from "react";
import { Button, Drawer } from "@heroui/react";
import { Copy } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  AGENT_ACCESS_API_KEY_ENV, AGENT_ACCESS_API_KEY_PLACEHOLDER, AGENT_ACCESS_MODEL_PLACEHOLDER, agentAccessSnippets, type AgentAccessNote,
} from "@/lib/agent-access";
import type { MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, type ModelRoutingProtocol } from "@/lib/model-routing";
import { TRAFFIC_WINDOW_MS } from "@/lib/model-routing-traffic";
import type { AgentKey } from "@/lib/types";
import { cn } from "@/lib/utils";
import { ModelHubLayerLogo } from "./model-hub-tool-list";

const NOTE_KEYS: Record<AgentAccessNote, MessageKey> = {
  buddyChat: "modelHub.agent.access.note.buddyChat",
  freehandGateway: "modelHub.agent.access.note.freehandGateway",
  noVersion: "modelHub.agent.access.note.noVersion",
  noVersionPi: "modelHub.agent.access.note.noVersionPi",
  v1beta: "modelHub.agent.access.note.v1beta",
  httpsOnly: "modelHub.agent.access.note.httpsOnly",
};

export function ModelHubConnectDrawer({ open, onOpenChange, agentKey, app, apiBaseUrl, rawToken, maskedToken, model, requests, onCopy }: {
  open: boolean; onOpenChange: (open: boolean) => void;
  agentKey: AgentKey; app: ModelRoutingProtocol; apiBaseUrl: string;
  rawToken: string; maskedToken: string;
  /** Fills the model placeholder; empty when no model name is known yet. */
  model: string;
  /** Requests recognised as this tool in the traffic window; null when unknown. */
  requests: number | null;
  onCopy: (value: string) => void;
}) {
  const { t } = useLocaleText();
  const [picked, setPicked] = React.useState<string | null>(null);
  React.useEffect(() => setPicked(null), [agentKey, app]);
  const snippets = React.useMemo(() => agentAccessSnippets(agentKey, apiBaseUrl), [agentKey, apiBaseUrl]);
  const snippet = snippets.find(item => item.id === picked) || snippets.find(item => item.protocol === app) || snippets[0];
  const agent = AGENT_DISPLAY_NAMES[agentKey];
  const fill = (code: string, key: string) => code.replaceAll(AGENT_ACCESS_API_KEY_PLACEHOLDER, key || AGENT_ACCESS_API_KEY_PLACEHOLDER)
    .replaceAll(AGENT_ACCESS_MODEL_PLACEHOLDER, model || AGENT_ACCESS_MODEL_PLACEHOLDER);
  const block = (code: string) => <div className="grid min-w-0 gap-2">
    <pre className="max-h-80 min-w-0 overflow-auto whitespace-pre rounded-lg border border-slate-300 bg-slate-50 p-3 font-mono text-xs leading-5 text-slate-900" tabIndex={0}>{fill(code, maskedToken)}</pre>
    <Button size="sm" variant="outline" className="h-9 w-fit pointer-coarse:h-11" onPress={() => onCopy(fill(code, rawToken))}>
      <Copy className="size-4" aria-hidden />{t(rawToken && code.includes(AGENT_ACCESS_API_KEY_PLACEHOLDER) ? "gateway.connect.copy" : "common.copy")}
    </Button>
  </div>;
  return (
    <Drawer.Backdrop isOpen={open} onOpenChange={onOpenChange}>
      <Drawer.Content placement="right"><Drawer.Dialog className="w-full max-w-xl bg-card text-foreground">
        <Drawer.CloseTrigger />
        <Drawer.Header><Drawer.Heading className="flex items-center gap-2.5 pr-12 text-base">
          <ModelHubLayerLogo layer={agentKey} />{t("gateway.connect.title", { agent })}
        </Drawer.Heading></Drawer.Header>
        <Drawer.Body className="grid min-w-0 content-start gap-4 overflow-y-auto pb-6 text-sm text-slate-700">
          {snippets.length > 1 ? <div role="group" aria-label={t("gateway.connect.variant")} className="flex min-w-0 flex-wrap gap-1">
            {snippets.map(item => {
              const on = item === snippet;
              return <button key={item.id} type="button" aria-pressed={on} onClick={() => setPicked(item.id)}
                className={cn("inline-flex h-9 items-center rounded-lg px-2.5 font-mono text-xs transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring pointer-coarse:h-11",
                  on ? "bg-sky-100 font-medium text-sky-800" : "bg-slate-100 text-slate-600 hover:bg-slate-200 hover:text-slate-900")}>{item.variant}</button>;
            })}
          </div> : null}
          {snippet ? <>
            <p>{snippet.file ? t("gateway.connect.file", { file: snippet.file }) : t("gateway.connect.shell")}</p>
            {block(snippet.code)}
            {!model && snippet.code.includes(AGENT_ACCESS_MODEL_PLACEHOLDER) ? <p className="text-xs text-slate-500">{t("gateway.connect.model", { placeholder: AGENT_ACCESS_MODEL_PLACEHOLDER })}</p> : null}
            {snippet.notes.length ? <ul className="grid gap-1 text-xs text-slate-500">{snippet.notes.map(note =>
              <li key={note} className={cn((note === "noVersion" || note === "noVersionPi") && "text-amber-700")}>{t(NOTE_KEYS[note])}</li>)}</ul> : null}
            {snippet.code.includes(AGENT_ACCESS_API_KEY_ENV) ? <><p>{t("gateway.connect.env")}</p>{block(`export ${AGENT_ACCESS_API_KEY_ENV}="${AGENT_ACCESS_API_KEY_PLACEHOLDER}"`)}</>
              : snippet.code.includes(AGENT_ACCESS_API_KEY_PLACEHOLDER) ? null : <><p>{t("gateway.connect.keyField")}</p>{block(AGENT_ACCESS_API_KEY_PLACEHOLDER)}</>}
          </> : null}
          <p className="rounded-lg border border-slate-300 bg-slate-50 px-3 py-2.5 text-xs leading-5 text-slate-600">{t("gateway.connect.detect", { agent })}</p>
          {requests === null ? null : <p role="status" className="flex items-center gap-2 text-xs">
            <span aria-hidden className={cn("model-route-dot shrink-0", requests ? "bg-emerald-500" : "bg-slate-300")} />
            {requests ? t("gateway.connect.seen", { agent, count: requests, minutes: TRAFFIC_WINDOW_MS / 60_000 }) : t("gateway.connect.notSeen", { agent })}
          </p>}
        </Drawer.Body>
      </Drawer.Dialog></Drawer.Content>
    </Drawer.Backdrop>
  );
}
