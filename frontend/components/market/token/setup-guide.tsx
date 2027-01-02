"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AppImport } from "@/components/dashboard/lazy-share-connect";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { smallestLimits } from "@/lib/share-catalog";
import { useModelLimits } from "@/lib/use-model-limits";
import type { ImportSource } from "@/lib/app-import";
import { CopyValue, modelName, muted, providerName, tab, useStatusNames, useWords, type Api, type Model } from "./common";
import { apiNames } from "./endpoints";
import { setupAlternatives, type OfferStatus } from "./model-groups";
import { apiOf, openCodeProtocol, marketSearchText, marketToolsFor, pasteSteps, toolNames, toolOf, toolsFor, type Tool } from "./setup";

/** How to call one model, by the tool in use. With a key, what is copied is ready to paste. */
export function SetupGuide({
  baseUrl,
  model,
  apis,
  api,
  setApi,
  secret: suppliedKey,
  allowWebSearch,
  statusOf,
  market,
  share,
}: {
  baseUrl: string;
  model: string;
  apis: Api[];
  api: Api;
  setApi: (api: Api) => void;
  /** The buyer's key. Shown masked, copied in full. */
  secret?: string;
  allowWebSearch?: boolean;
  /** Whether an API has supply now. Anything but `ready` is shown on its tab. */
  statusOf?: (api: Api) => OfferStatus;
  market?: { models: Model[]; open: boolean; choose: (m: Model) => void; running?: boolean };
  share?: { shareId: string; source: ImportSource; loading: boolean; onCopied?: () => void; responsesWebsocket?: boolean; allowWebSearch?: boolean; sampleModel?: string | null; keyFor: (name: string) => { secret?: string; field: React.ReactNode } };
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const names = useStatusNames();
  const mark = (id: Api) =>
    !statusOf || statusOf(id) === "ready" ? null : <span className="font-normal text-slate-500">{names[statusOf(id)]}</span>;
  // A missing tool can be previewed without changing the selected, usable API.
  const [preview, setPreview] = React.useState<Tool>();
  const [powershell, setPowershell] = React.useState(false);
  React.useEffect(() => setPowershell(/^win/i.test(navigator.platform)), []);
  const tools = market ? marketToolsFor(apis) : toolsFor(apis, !share || !!(model || share.sampleModel));
  const wanted = preview && apiOf(preview);
  const missing = wanted && !apis.includes(wanted) ? wanted : undefined;
  const tool = preview && tools.includes(preview) && (!wanted || missing) ? preview : toolOf(api);
  const name = model || share?.sampleModel;
  const shareLimits = useModelLimits(openCodeProtocol(api), tool === "opencode" && name && share
    ? [{ shareId: share.shareId, model: name }] : []);
  const tabs = (
    <div role="group" aria-label={w("接入工具", "Client")} className="flex flex-wrap gap-1">
      {tools.map((id) => {
        const own = apiOf(id);
        return (
          <button
            key={id}
            type="button"
            className={tab(id === tool)}
            aria-pressed={id === tool}
            disabled={market?.running && !!own && own !== api && apis.includes(own)}
            onClick={() => {
              if (own && apis.includes(own)) {
                setApi(own);
                setPreview(undefined);
              } else setPreview(id);
            }}
          >
            {id === "claude" || id === "codex" || id === "gemini" ? <ShareAppLogo app={id} size={14} /> : null}
            {id === "other" ? w("其他工具", "Other clients") : toolNames[id]}
            {own && apis.includes(own) ? mark(own) : null}
          </button>
        );
      })}
    </div>
  );
  if (missing && market && tool !== "other") {
    const name = toolNames[tool];
    const alternatives = setupAlternatives(market.models, market.open, missing);
    return (
      <div className="grid min-w-0 gap-3">
        {tabs}
        <p role="status" className="text-sm text-slate-700">
          {w(`这个模型还不支持 ${name}。`, `This model doesn't work with ${name} yet.`)}
        </p>
        {alternatives.length > 0 && (
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span className={muted}>{w("可以换用", "Try instead")}</span>
            {alternatives.map((m) => (
              <Button
                key={m.model}
                className="h-9 min-w-0 max-w-full focus-visible:outline-offset-[-2px]"
                size="sm"
                variant="outline"
                isDisabled={market.running}
                onPress={() => {
                  setPreview(undefined);
                  setApi(missing);
                  market.choose(m);
                }}
              >
                <span className="truncate">
                  {modelName(m.model)}{m.model === model ? " · " + providerName(m.supplier, w) : ""}
                </span>
              </Button>
            ))}
          </div>
        )}
      </div>
    );
  }
  const connection = share?.keyFor(tool === "other" ? w("其他工具", "Other clients") : toolNames[tool]);
  const secret = connection?.secret ?? suppliedKey;
  const options = {
    baseUrl, model, api, sampleModel: share?.sampleModel, responsesWebsocket: share?.responsesWebsocket,
    limits: market ? smallestLimits(market.models
      .filter(m => m.model === model && (m.api ?? "responses") === api && m.quote)
      .map(m => m.capabilities)) : shareLimits,
    allowWebSearch: share ? share.allowWebSearch : allowWebSearch,
  };
  const steps = pasteSteps(tool, {
    ...options, key: secret || "", share: !!share, powershell,
  }, "<" + w("你的 API Key", "YOUR_API_KEY") + ">");
  return (
    <div className="grid min-w-0 gap-3">
      {tabs}
      {!share && !allowWebSearch && (
        <p className={muted}>{suppliedKey ? marketSearchText(w).notice : w("此入口当前不支持联网搜索。", "Web search is unavailable on this API.")}</p>
      )}
      {connection?.field}
      {secret && !share?.loading && tool !== "curl" && (
        <AppImport key={tool} {...options} tool={tool} apis={apis} apiKey={secret} source={share?.source ?? "token"} onCopied={share?.onCopied} />
      )}
      {(tool === "curl" || tool === "opencode") && apis.length > 1 ? (
        <div role="group" aria-label="API" className="flex flex-wrap gap-1">
          {apis.map((id) => (
            <button
              key={id}
              type="button"
              className={tab(id === api)}
              aria-pressed={id === api}
              disabled={market?.running && id !== api}
              onClick={() => setApi(id)}
            >
              {apiNames[id]}
              {mark(id)}
            </button>
          ))}
        </div>
      ) : null}
      {tool !== "other" && tool !== "curl" ? (
        <div role="group" aria-label={w("终端", "Shell")} className="flex flex-wrap gap-1">
          {["macOS / Linux", "Windows PowerShell"].map((label, i) => (
            <button key={label} type="button" className={tab(powershell === !!i)}
              aria-pressed={powershell === !!i} onClick={() => setPowershell(!!i)}>
              {label}
            </button>
          ))}
        </div>
      ) : null}
      {tool === "other" ? (
        <>
          {!share && !apis.includes("chat") && (
            <p className="text-sm text-slate-700">
              {w("多数聊天软件用 Chat Completions，这个模型还没开放。", "Most chat apps use Chat Completions. This model doesn't support it yet.")}
            </p>
          )}
          {!share && <CopyValue label={w("API 地址", "API address")} value={baseUrl} />}
          {!share && suppliedKey && <p className={muted}>
            {w(
              "工具里有「用量查询」的话，选『通用模板』或『Sub2API』，填上面的地址和 Key，就能看到余额。",
              "If your tool has a Usage Query, pick “General Template” or “Sub2API” and enter the API address and key above to see your balance.",
            )}
          </p>}
          {model ? <CopyValue label={w("模型 ID", "Model ID")} value={model} disabled={share?.loading} />
            : share?.sampleModel && <CopyValue label={w("示例模型 ID", "Sample model ID")} value={share.sampleModel} disabled={share.loading} />}
          {!share && <p className={muted}>
            {w("支持的 API：", "APIs: ") + apis.map((id) => apiNames[id]).join(w("、", ", "))}
            {w("。地址带不带 /v1 都可以。", ". The address works with or without /v1.")}
          </p>}
        </>
      ) : (
        <>
          {tool === "codex" && <p className={muted}>
            {!share && !allowWebSearch
              ? w("已有 config.toml 时，先删掉旧的 TokenSwitch 配置。把 model、model_provider 和 web_search 放在文件开头，替换同名项。", "In an existing config.toml, remove old TokenSwitch settings. Put model, model_provider and web_search at the top, replacing any existing entries.")
              : !share
                ? w('把 model 和 model_provider 放在 config.toml 开头。删除旧的 TokenSwitch 配置和禁用搜索的 web_search 设置。', 'Put model and model_provider at the top of config.toml. Remove old TokenSwitch settings and any web_search setting that disables search.')
              : model
                ? w("已有 config.toml 时，先删掉旧的 TokenSwitch 配置，再把 model 和 model_provider 两行放到文件最上面。", "If you already have a config.toml, remove any older TokenSwitch settings, then put model and model_provider at the very top.")
                : w("已有 config.toml 时，先删掉旧的 TokenSwitch 配置，再把 model_provider 放到文件最上面。", "If you already have a config.toml, remove any older TokenSwitch settings, then put model_provider at the very top.")}
          </p>}
          {steps.map((step, i) => (
            <CopyValue
              key={tool + i}
              label={
                (steps.length > 1 ? i + 1 + ". " : "") +
                (step.target === "terminal"
                  ? w("在终端运行", "Run in a terminal")
                  : w("写入 ", "Add to ") + step.target)
              }
              value={step.code}
              onCopied={step.code.includes(baseUrl) || (secret && step.code.includes(secret)) ? share?.onCopied : undefined}
              masked={step.masked}
              disabled={!!share && (share.loading || !secret)}
            />
          ))}
          <p className={muted}>
            {share?.loading ? w("正在读取 API Key…", "Loading your API key…") : secret
              ? w(
                  "屏幕上隐去了 Key，复制的内容已带完整 Key，可直接粘贴。",
                  "The key is masked here. What you copy carries it in full.",
                )
              : share
                ? t("account.apiKeys.config")
                : w("获取 API Key 后，可复制已填好 Key 的命令。", "Get an API key to copy these with the key filled in.")}
          </p>
        </>
      )}
    </div>
  );
}
