"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { CopyValue, field, muted, useAction } from "@/components/market/token/common";
import { createShareKey, recordShareOnboarding } from "@/lib/api";
import type { useShareConnectionToken } from "@/lib/use-share-connection-token";

export type Credentials = ReturnType<typeof useShareConnectionToken>;

export function ToolKey({ credentials: c, name, onCopied }: { credentials: Credentials; name: string; onCopied?: () => void }) {
  const { locale, t } = useLocaleText();
  const sentences = (...parts: string[]) => parts.join(locale === "zh-CN" ? "" : " ");
  const task = useAction();
  const [paste, setPaste] = React.useState(false);
  const [unknown, setUnknown] = React.useState(false);
  const [copied, setCopied] = React.useState(false);
  const created = React.useRef(false);
  const secret = c.secret?.tool === name ? c.secret : undefined;
  if (!c.matchesActor) return null;
  if (c.loading) return <p className={muted}>{t("common.loading")}</p>;
  if (c.error) return <Alert status="danger">{t("account.apiKeys.loadError")} <Button variant="outline" className="h-9" onPress={c.retry}>{t("common.retry")}</Button></Alert>;
  const generate = () => task.run(async () => {
    const { apiToken } = await createShareKey({ name, shareIds: c.shareId ? [c.shareId] : [], dailyLimitPicos: null, expiresMs: null });
    if (!c.isCurrent()) return;
    created.current = true;
    c.setSecret({ value: apiToken, tool: name, created: true });
    try {
      await navigator.clipboard.writeText(apiToken);
      setCopied(true);
      if (c.shareId) recordShareOnboarding(c.shareId, "key_copied");
      onCopied?.();
    } catch { setCopied(false); }
  });
  // The button that had the focus is gone now. Left on the page, it would put
  // Escape and Tab outside the dialog.
  if (secret?.created) return <div role="group" aria-label={name + " · API Key"} tabIndex={-1} className="grid min-w-0 gap-1 outline-none"
    ref={node => { if (node && created.current) { created.current = false; node.focus({ preventScroll: true }); } }}>
    <CopyValue label={name + " · API Key"} value={secret.value} secret="visible" onCopied={onCopied} />
    <p role="status" className={muted}>{!task.busy && sentences(t(copied ? "account.apiKeys.copied" : "account.apiKeys.manual"), t("account.apiKeys.once"))}</p>
  </div>;
  const existing = paste || !!secret;
  const hint = t(c.shareId ? "account.apiKeys.toolShare" : "account.apiKeys.toolGateway", { name });
  return <div className="grid min-w-0 gap-2">
    <div className="flex min-w-0 flex-wrap gap-2">
      <Button size="sm" variant="primary" className="h-9" isDisabled={task.busy} onPress={() => void generate()}>{t("account.apiKeys.generate")}</Button>
      {!!c.keys.length && !existing && <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={() => setPaste(true)}>{t("account.apiKeys.existing")}</Button>}
    </div>
    <p className={muted}>{sentences(hint, t("account.apiKeys.once"))}</p>
    {task.error && <Alert status="danger">{task.error}</Alert>}
    {existing && <label className="grid min-w-0 gap-1 text-xs text-slate-700">
      {t("account.apiKeys.paste")}
      <input type="password" defaultValue={secret?.value} className={field} aria-invalid={unknown || undefined} autoComplete="off" placeholder="ccrt_…" onChange={e => {
        const value = e.target.value.trim();
        const valid = /^ccrt_[a-zA-Z0-9]{48}$/.test(value) && c.keys.some(k => value.startsWith(k.prefix));
        c.setSecret(valid ? {value,tool:name,created:false} : undefined);
        setPaste(true);
        setUnknown(!!value && !valid);
      }} />
      {unknown && <span role="status" className="text-rose-700">{t("account.apiKeys.unknown")}</span>}
      {!secret && <span className="break-words">{t("account.apiKeys.usable", { keys: c.keys.map(k => k.name + " · " + k.prefix + "…").join(locale === "zh-CN" ? "、" : ", ") })}</span>}
    </label>}
  </div>;
}
