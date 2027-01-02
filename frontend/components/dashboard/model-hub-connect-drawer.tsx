"use client";

// How to point one tool at the gateway: its config, ready to copy with the real
// key, and whether a request from it has arrived.
import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import * as React from "react";
import { Button, Drawer } from "@heroui/react";
import { Copy } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { field } from "@/components/market/token/common";
import { apiOf, maskKey, setupSteps, toolNames } from "@/components/market/token/setup";
import { useModelLimits, type ModelTarget } from "@/lib/use-model-limits";
import { useShareConnectionToken } from "@/lib/use-share-connection-token";
import { AppImport } from "./lazy-share-connect";
import { ToolKey } from "./tool-key";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  AGENT_ACCESS_API_KEY_ENV, AGENT_ACCESS_API_KEY_PLACEHOLDER, AGENT_ACCESS_MODEL_PLACEHOLDER, agentAccessSnippets, agentEntryBase, openCodeConfig, type AgentAccessNote,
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

export function ModelHubConnectDrawer({ open, onOpenChange, agentKey, app, apiBaseUrl, model, modelTargets, sampleModel, requests, viaSeller, allowWebSearch, onCopy }: {
  open: boolean; onOpenChange: (open: boolean) => void;
  agentKey: AgentKey | null; app: ModelRoutingProtocol; apiBaseUrl: string;
  /** Fills the model placeholder; empty when no model name is known yet. */
  model: string;
  modelTargets?: (protocol: ModelRoutingProtocol, model: string) => ModelTarget[];
  /** Only for an import that must name a model. */
  sampleModel?: string | null;
  /** Requests recognised as this tool in the traffic window; null when unknown. */
  requests: number | null;
  viaSeller: boolean;
  allowWebSearch?: boolean;
  onCopy: (value: string) => void;
}) {
  const { t } = useLocaleText();
  const { session } = useAuth();
  const credentials = useShareConnectionToken(open, session?.user?.id, session?.user?.email);
  const [modelId, setModelId] = React.useState("");
  const [picked, setPicked] = React.useState<string | null>(null);
  React.useEffect(() => { setPicked(null); setModelId(""); }, [agentKey, app, credentials.actor]);
  const snippets = React.useMemo(() => agentKey ? agentAccessSnippets(agentKey, apiBaseUrl, allowWebSearch) : [], [agentKey, apiBaseUrl, allowWebSearch]);
  const agent = agentKey ? AGENT_DISPLAY_NAMES[agentKey] : toolNames.gemini;
  const tool = !agentKey ? "gemini" : agentKey === "claude-code" ? "claude" : agentKey === "codex" || agentKey === "opencode" ? agentKey : null;
  const rawToken = credentials.secret?.tool === agent ? credentials.secret.value : "";
  const maskedToken = rawToken ? maskKey(rawToken) : "";
  // Suggestions can come from request logs. Keep substitutions safe in JSON, TOML and shell strings.
  const modelPattern = /^[a-z0-9][a-z0-9._+:/@\[\]-]*$/i;
  const suggested = modelPattern.test(model) ? model : "";
  const selectedModel = suggested || (modelPattern.test(modelId.trim()) ? modelId.trim() : "");
  const sample = sampleModel && modelPattern.test(sampleModel) ? sampleModel : null;
  const limitModel = selectedModel || sample;
  const variant = snippets.find(item => item.id === picked) || snippets.find(item => item.protocol === app) || snippets[0];
  const protocol = variant?.protocol ?? app;
  const limits = useModelLimits(protocol, open && tool === "opencode" && limitModel
    ? modelTargets?.(protocol, limitModel) ?? [] : []);
  const snippet = agentKey
    ? variant
    : apiBaseUrl && {
        file: null, notes: [],
        code: setupSteps("gemini", {
          baseUrl: agentEntryBase(apiBaseUrl), key: AGENT_ACCESS_API_KEY_PLACEHOLDER, model: selectedModel, api: "gemini", share: true,
        })[0].code,
      };
  const fill = (code: string, key: string) => code.replaceAll(AGENT_ACCESS_API_KEY_PLACEHOLDER, key || AGENT_ACCESS_API_KEY_PLACEHOLDER)
    .replaceAll(AGENT_ACCESS_MODEL_PLACEHOLDER, selectedModel || AGENT_ACCESS_MODEL_PLACEHOLDER);
  const block = (code: string) => <div className="grid min-w-0 gap-2">
    <pre className="max-h-80 min-w-0 overflow-auto whitespace-pre rounded-lg border border-slate-300 bg-slate-50 p-3 font-mono text-xs leading-5 text-slate-900" tabIndex={0}>{fill(code, maskedToken)}</pre>
    <Button size="sm" variant="outline" className="h-9 w-fit pointer-coarse:h-11" isDisabled={!rawToken || (!selectedModel && code.includes(AGENT_ACCESS_MODEL_PLACEHOLDER))} onPress={() => onCopy(fill(code, rawToken))}>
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
          {viaSeller && <SellerRequestNotice />}
          {snippets.length > 1 ? <div role="group" aria-label={t("gateway.connect.variant")} className="flex min-w-0 flex-wrap gap-1">
            {snippets.map(item => {
              const on = item === snippet;
              return <button key={item.id} type="button" aria-pressed={on} onClick={() => setPicked(item.id)}
                className={cn("inline-flex h-9 items-center rounded-lg px-2.5 font-mono text-xs transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring pointer-coarse:h-11",
                  on ? "bg-sky-100 font-medium text-sky-800" : "bg-slate-100 text-slate-600 hover:bg-slate-200 hover:text-slate-900")}>{item.variant}</button>;
            })}
          </div> : null}
          {open && <ToolKey key={credentials.actor + agent} name={agent} credentials={credentials} />}
          {open && rawToken && tool && snippet && (
            <AppImport key={tool} tool={tool} api={apiOf(protocol)} limits={limits} source="gateway" apiKey={rawToken} baseUrl={apiBaseUrl} model={selectedModel} sampleModel={sample} allowWebSearch={allowWebSearch} />
          )}
          {snippet ? <>
            <p>{snippet.file ? t("gateway.connect.file", { file: snippet.file }) : t("gateway.connect.shell")}</p>
            {!suggested && snippet.code.includes(AGENT_ACCESS_MODEL_PLACEHOLDER) ? <label className="grid min-w-0 gap-1">{t("gateway.connect.model", { placeholder: AGENT_ACCESS_MODEL_PLACEHOLDER })}
              <input className={field} value={modelId} onChange={e => setModelId(e.target.value)} placeholder={AGENT_ACCESS_MODEL_PLACEHOLDER} />
              {modelId.trim() && !selectedModel && <span role="alert" className="text-xs text-danger">{t("gateway.connect.modelInvalid")}</span>}
            </label> : null}
            {block(tool === "opencode" && limits.contextWindow
              ? openCodeConfig(apiBaseUrl, protocol, AGENT_ACCESS_MODEL_PLACEHOLDER, limits) : snippet.code)}
            {snippet.notes.length ? <ul className="grid gap-1 text-xs text-slate-500">{snippet.notes.map(note =>
              <li key={note}>{t(NOTE_KEYS[note])}</li>)}</ul> : null}
            {snippet.code.includes(AGENT_ACCESS_API_KEY_ENV) ? <><p>{t("gateway.connect.env")}</p>{block(`export ${AGENT_ACCESS_API_KEY_ENV}="${AGENT_ACCESS_API_KEY_PLACEHOLDER}"`)}</>
              : snippet.code.includes(AGENT_ACCESS_API_KEY_PLACEHOLDER) ? null : <><p>{t("gateway.connect.keyField")}</p>{block(AGENT_ACCESS_API_KEY_PLACEHOLDER)}</>}
          </> : null}
          {agentKey && <p className="rounded-lg border border-slate-300 bg-slate-50 px-3 py-2.5 text-xs leading-5 text-slate-600">{t("gateway.connect.detect", { agent })}</p>}
          {requests === null ? null : <p role="status" className="flex items-center gap-2 text-xs">
            <span aria-hidden className={cn("model-route-dot shrink-0", requests ? "bg-emerald-500" : "bg-slate-300")} />
            {requests ? t("gateway.connect.seen", { agent, count: requests, minutes: TRAFFIC_WINDOW_MS / 60_000 }) : t("gateway.connect.notSeen", { agent })}
          </p>}
        </Drawer.Body>
      </Drawer.Dialog></Drawer.Content>
    </Drawer.Backdrop>
  );
}
