"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { appImportLink, importTarget, type AppImportOptions } from "@/lib/app-import";
import { heading, muted, useWords } from "./common";

export function AppImport({ onCopied, ...options }: AppImportOptions & { onCopied?: () => void }) {
  const { locale } = useLocaleText();
  const w = useWords();
  const [desktop, setDesktop] = React.useState(false);
  const [sent, setSent] = React.useState(false);
  React.useEffect(() => {
    const { userAgent, maxTouchPoints } = navigator;
    setDesktop(!/Android|iPhone|iPad|iPod/i.test(userAgent) && !(/Macintosh/.test(userAgent) && maxTouchPoints > 1));
  }, []);
  React.useEffect(() => {
    if (!sent) return;
    const timer = window.setTimeout(() => setSent(false), 3000);
    return () => window.clearTimeout(timer);
  }, [sent]);

  const target = importTarget(options);
  if (!desktop || !target) return null;
  const { name, site } = target;
  const send = () => {
    if (sent) return;
    const link = appImportLink(options, window.location.origin, locale);
    if (!link) return;
    try {
      window.location.assign(link);
    } catch {
      // A blocked navigation can include the credential in the error. Keep it private.
      return;
    }
    setSent(true);
    onCopied?.();
  };
  return <>
    <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
      <Button size="sm" variant="primary" className="h-9 focus-visible:outline-offset-[-2px]" onPress={send} isDisabled={sent}>
        <span aria-live="polite">{sent
          ? w(`已发送，请在 ${name} 里确认`, `Sent. Confirm in ${name}`)
          : w(`导入到 ${name}`, `Import to ${name}`)}</span>
      </Button>
      <p className={muted}>
        {w("没反应？先", "Nothing happened? ")}
        <a href={site} target="_blank" rel="noopener noreferrer"
          className="rounded text-sky-700 underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
          {w(`装 ${name}`, `Install ${name}`)}
        </a>
        {w("，再点一次。", " and try again.")}
      </p>
      <p className={muted + " basis-full"}>{options.tool === "other"
        ? w("导入后，在 Cherry Studio 里点「管理」添加模型。", "After importing, click Manage in Cherry Studio to add a model.")
        : w(`导入后，在 ${name} 里启用它才会生效。`, `After importing, enable it in ${name} to start using it.`)}</p>
    </div>
    <h5 className={heading}>{w("或者自己配置", "Or set up manually")}</h5>
  </>;
}
