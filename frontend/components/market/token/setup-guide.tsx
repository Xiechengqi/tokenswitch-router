"use client";

import * as React from "react";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { CopyValue, maskKey, muted, tab, useStatusNames, useWords, type Api } from "./common";
import { apiNames } from "./endpoints";
import type { OfferStatus } from "./model-groups";
import { apiOf, setupSteps, toolNames, toolOf, toolsFor, type Tool } from "./setup";

/** How to call one model, by the tool in use. With a key, what is copied is ready to paste. */
export function SetupGuide({
  baseUrl,
  model,
  apis,
  api,
  setApi,
  secret,
  statusOf,
}: {
  baseUrl: string;
  model: string;
  apis: Api[];
  api: Api;
  setApi: (api: Api) => void;
  /** The buyer's key. Shown masked, copied in full. */
  secret?: string;
  /** Whether an API has supply now. Anything but `ready` is shown on its tab. */
  statusOf: (api: Api) => OfferStatus;
}) {
  const w = useWords();
  const names = useStatusNames();
  const mark = (id: Api) =>
    statusOf(id) === "ready" ? null : <span className="font-normal text-slate-500">{names[statusOf(id)]}</span>;
  // A tool stands for its API. These two take whichever API is selected.
  const [free, setFree] = React.useState<"curl" | "other">();
  const tool: Tool = free ?? toolOf(api);
  const placeholder = "<" + w("你的 API Key", "YOUR_API_KEY") + ">";
  const steps = (key: string) => (tool === "other" ? [] : setupSteps(tool, { baseUrl, model, key, api }));
  const shown = steps(secret ? maskKey(secret) : placeholder);
  const copied = steps(secret ?? placeholder);
  return (
    <div className="grid min-w-0 gap-3">
      <div role="group" aria-label={w("接入工具", "Client")} className="flex flex-wrap gap-1">
        {toolsFor(apis).map((id) => {
          const own = apiOf(id);
          return (
            <button
              key={id}
              type="button"
              className={tab(id === tool)}
              aria-pressed={id === tool}
              onClick={() => {
                if (own) setApi(own);
                setFree(id === "curl" || id === "other" ? id : undefined);
              }}
            >
              {id === "claude" || id === "codex" || id === "gemini" ? <ShareAppLogo app={id} size={14} /> : null}
              {id === "other" ? w("其他工具", "Other clients") : toolNames[id]}
              {own ? mark(own) : null}
            </button>
          );
        })}
      </div>
      {tool === "curl" && apis.length > 1 ? (
        <div role="group" aria-label="API" className="flex flex-wrap gap-1">
          {apis.map((id) => (
            <button
              key={id}
              type="button"
              className={tab(id === api)}
              aria-pressed={id === api}
              onClick={() => setApi(id)}
            >
              {apiNames[id]}
              {mark(id)}
            </button>
          ))}
        </div>
      ) : null}
      {tool === "other" ? (
        <>
          <CopyValue label={w("API 地址", "API address")} value={baseUrl} />
          <CopyValue label={w("模型 ID", "Model ID")} value={model} />
          <p className={muted}>
            {w("支持的 API：", "APIs: ") + apis.map((id) => apiNames[id]).join(w("、", ", "))}
            {w("。地址带不带 /v1 都可以。", ". The address works with or without /v1.")}
          </p>
        </>
      ) : (
        <>
          {shown.map((step, i) => (
            <CopyValue
              key={tool + i}
              label={
                (shown.length > 1 ? i + 1 + ". " : "") +
                (step.target === "terminal"
                  ? w("在终端运行", "Run in a terminal")
                  : w("写入 ", "Add to ") + step.target)
              }
              value={copied[i].code}
              masked={step.code === copied[i].code ? undefined : step.code}
            />
          ))}
          <p className={muted}>
            {secret
              ? w(
                  "屏幕上隐去了 Key，复制的内容已带完整 Key，可直接粘贴。",
                  "The key is masked here. What you copy carries it in full.",
                )
              : w("获取 API Key 后，可复制已填好 Key 的命令。", "Get an API key to copy these with the key filled in.")}
          </p>
        </>
      )}
    </div>
  );
}
