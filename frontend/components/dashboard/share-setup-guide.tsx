"use client";

import * as React from "react";
import { Check, Copy, TerminalSquare } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { codexAccessConfig } from "@/lib/agent-access";
import { shareSetupOrigin } from "@/lib/share-onboarding";
import { CORE_SHARE_APPS, SHARE_APP_LABELS, type CoreShareApp } from "@/lib/share-app";

function examples(app: CoreShareApp, url: string) {
  const auth = "-H 'Authorization: Bearer <YOUR_API_KEY>'";
  const json = "-H 'Content-Type: application/json'";
  switch (app) {
    case "claude":
      return [
        [
          "Claude Code",
          `export ANTHROPIC_BASE_URL='${url}'\nexport ANTHROPIC_AUTH_TOKEN='<YOUR_API_KEY>'\nclaude`,
        ],
        [
          "HTTP",
          `curl '${url}/v1/messages' ${auth} ${json} -H 'anthropic-version: 2023-06-01' -d '{"model":"<MODEL>","max_tokens":32,"messages":[{"role":"user","content":"Hello"}]}'`,
        ],
      ];
    case "codex":
      return [
        ["OpenAI · Base URL", url + "/v1"],
        ["Codex · ~/.codex/config.toml", codexAccessConfig(url + "/v1")],
        ["Codex · Shell", "export TOKENSWITCH_API_KEY='<YOUR_API_KEY>'\ncodex -m '<MODEL>'"],
        ["HTTP", `curl '${url}/v1/responses' ${auth} ${json} -d '{"model":"<MODEL>","input":"Hello"}'`],
      ];
    case "gemini":
      return [
        [
          "Gemini CLI",
          `export GOOGLE_GEMINI_BASE_URL='${url}'\nexport GEMINI_API_KEY='<YOUR_API_KEY>'\ngemini`,
        ],
        [
          "HTTP",
          `curl '${url}/v1beta/models/<MODEL>:generateContent' -H 'x-goog-api-key: <YOUR_API_KEY>' ${json} -d '{"contents":[{"parts":[{"text":"Hello"}]}]}'`,
        ],
      ];
  }
}

const CHIP =
  "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const CHIP_ON = "bg-sky-100 font-semibold text-sky-800";
const CHIP_OFF = "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900";

/**
 * Copyable client setup for one Share. Commands carry placeholders only: the
 * live key never enters the DOM here, the buyer pastes it in their own shell.
 */
export function ShareSetupGuide({ apps, baseUrl }: { apps: readonly string[]; baseUrl: string }) {
  const { t } = useLocaleText();
  const supported = CORE_SHARE_APPS.filter((app) => apps.includes(app));
  const [picked, setPicked] = React.useState<CoreShareApp>();
  const [format, setFormat] = React.useState(0);
  const [copied, setCopied] = React.useState(false);
  const app = picked && supported.includes(picked) ? picked : supported[0];
  const origin = shareSetupOrigin(baseUrl);
  if (!app || !origin) return null;
  const rows = examples(app, origin);
  const [name, content] = rows[Math.min(format, rows.length - 1)];
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(content);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // The block stays selectable for a manual copy.
    }
  };
  const copyLabel = `${t(copied ? "dashboard.connectDialog.copyOk" : "dashboard.connectDialog.copy")} · ${name}`;
  return (
    <section className="grid min-w-0 gap-2" aria-labelledby="share-setup-guide-title">
      <div className="flex items-center gap-2">
        <TerminalSquare className="size-4 shrink-0 text-slate-500" aria-hidden="true" />
        <h3 id="share-setup-guide-title" className="text-sm font-semibold text-slate-900">{t("onboard.guide")}</h3>
      </div>
      <div className="min-w-0 overflow-hidden rounded-lg border border-slate-300">
        <div className="grid gap-2 border-b border-slate-200 bg-slate-50 p-2">
          {supported.length > 1 ? (
            <div role="group" aria-label={t("dashboard.connectDialog.configApp")} className="flex min-w-0 flex-wrap gap-1">
              {supported.map((item) => (
                <button key={item} type="button" aria-pressed={item === app}
                  className={`${CHIP} ${item === app ? CHIP_ON : CHIP_OFF}`}
                  onClick={() => { setPicked(item); setFormat(0); }}>
                  <ShareAppLogo app={item} size={14} />
                  {SHARE_APP_LABELS[item]}
                </button>
              ))}
            </div>
          ) : null}
          <div className="flex min-w-0 items-start gap-1">
            <div role="group" aria-label={t("dashboard.connectDialog.configFormat")} className="flex min-w-0 flex-1 flex-wrap gap-1">
              {rows.map(([label], index) => (
                <button key={label} type="button" aria-pressed={label === name}
                  className={`${CHIP} ${label === name ? CHIP_ON : CHIP_OFF}`}
                  onClick={() => setFormat(index)}>
                  {label}
                </button>
              ))}
            </div>
            <button type="button" onClick={copy} title={copyLabel} aria-label={copyLabel}
              className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-200 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
              {copied ? <Check className="size-4 text-emerald-600" /> : <Copy className="size-4" />}
            </button>
          </div>
        </div>
        <pre className="max-h-56 overflow-auto whitespace-pre-wrap break-all bg-white p-3 font-mono text-xs leading-5 text-slate-800">
          {content}
        </pre>
      </div>
      <p className="text-xs leading-5 text-slate-500">{t("onboard.example")}</p>
    </section>
  );
}
