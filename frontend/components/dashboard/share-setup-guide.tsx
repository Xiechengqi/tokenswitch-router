"use client";

import * as React from "react";
import { ToolKey, type Credentials } from "./tool-key";
import { CompactSelect } from "@/components/common/compact-select";
import { muted, useWords, type Api } from "@/components/market/token/common";
import { serves } from "@/components/market/token/endpoints";
import { apiOf, policyModels } from "@/components/market/token/setup";
import { SetupGuide } from "@/components/market/token/setup-guide";
import { CORE_SHARE_APPS } from "@/lib/share-app";
import { shareSetupOrigin } from "@/lib/share-onboarding";
import type { ShareAppRuntimes } from "@/lib/types";

export function ShareSetupGuide({ shareId, apps, baseUrl, shareName, runtimes, models, sampleModel, credentials, loading, responsesWebsocket, allowWebSearch, onCopied }: {
  shareId: string;
  onCopied?: () => void;
  apps: readonly string[];
  responsesWebsocket?: boolean;
  allowWebSearch?: boolean;
  baseUrl: string;
  shareName?: string;
  runtimes?: ShareAppRuntimes;
  models?: string[];
  sampleModel?: string | null;
  credentials: Credentials;
  loading: boolean;
}) {
  const w = useWords();
  const [picked, setApi] = React.useState<Api>();
  const [selected, select] = React.useState("");
  const supported = CORE_SHARE_APPS.filter((app) => apps.includes(app));
  const app = supported.find((id) => apiOf(id) === picked) ?? supported[0];
  const origin = shareSetupOrigin(baseUrl);
  if (!app || !origin) return null;

  const runtime = runtimes?.[app];
  const probe = runtime?.modelProbe?.wireModel;
  const choices = models ?? policyModels(runtime?.modelPolicy);
  const model = choices.includes(selected) ? selected : choices[0] ?? "";
  return (
    <section className="grid min-w-0 gap-2" aria-label={w("配置 AI 工具", "Configure your AI tool")}>
      {choices.length > 1 ? (
        <CompactSelect
          ariaLabel={w("模型 ID", "Model ID")} value={model} onChange={select}
          options={choices.map((value) => ({ value, label: value }))}
          className="max-w-full sm:max-w-xs" triggerClassName="h-9 border-input"
        />
      ) : !model ? (
        <p className={muted}>{w("这个 Share 不限定模型，工具用自己的默认模型。", "This Share leaves the model up to your tool. It will use its default.")}</p>
      ) : null}
      {app === "codex" && responsesWebsocket && (
        <p className={muted}>{w("此 Share 已启用上游长连接。已有配置请在供应商段加入 supports_websockets = true，重启 Codex。实际复用情况可查看请求记录。", "This Share supports upstream WebSocket reuse. Add supports_websockets = true to the provider section and restart Codex. Request logs show actual reuse.")}</p>
      )}
      <SetupGuide
        baseUrl={origin} model={model}
        api={apiOf(app)!} apis={supported.map((id) => apiOf(id)!)}
        setApi={(api) => { setApi(api); select(""); }}
        share={{ shareId, source: shareName ? { shareName } : "gateway", loading, onCopied, allowWebSearch, responsesWebsocket: app === "codex" && responsesWebsocket, keyFor: name => ({
          secret: credentials.secret?.tool === name ? credentials.secret.value : undefined,
          field: <ToolKey key={credentials.actor + name} name={name} credentials={credentials} onCopied={onCopied} />,
        }), sampleModel: sampleModel ?? (probe && serves(runtime?.modelPolicy, probe) ? probe : null) }}
      />
    </section>
  );
}
