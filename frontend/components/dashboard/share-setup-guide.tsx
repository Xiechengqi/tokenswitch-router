"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { codexAccessConfig } from "@/lib/agent-access";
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

export function ShareSetupGuide({ apps, baseUrl }: { apps: readonly string[]; baseUrl: string }) {
  const { t } = useLocaleText();
  const supported = CORE_SHARE_APPS.filter((app) => apps.includes(app));
  if (!supported.length || !/^https:\/\/[a-z0-9.-]+(:\d+)?$/i.test(baseUrl)) return null;
  return (
    <details className="min-w-0 rounded-lg border border-slate-300 text-sm">
      <summary className="cursor-pointer p-3 font-medium focus-visible:ring-2 focus-visible:ring-inset">
        {t("onboard.guide")}
      </summary>
      <div className="grid min-w-0 gap-3 px-3 pb-3">
        <p className="text-xs text-slate-600">{t("onboard.example")}</p>
        {supported.map((app) => (
          <details key={app} open={supported.length === 1}>
            <summary className="cursor-pointer py-1 font-medium">{SHARE_APP_LABELS[app]}</summary>
            {examples(app, baseUrl).map(([name, content]) => (
              <div key={name} className="mt-2 grid min-w-0 gap-1">
                <span className="text-xs text-slate-600">{name}</span>
                <pre className="select-all whitespace-pre-wrap break-all rounded-lg bg-slate-50 p-2 text-xs">
                  {content}
                </pre>
              </div>
            ))}
          </details>
        ))}
      </div>
    </details>
  );
}
