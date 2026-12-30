"use client";

import * as React from "react";
import { Alert, Button, Input, Modal } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { parseJson } from "@/lib/api";
import { authFetch } from "@/lib/auth";
import type { OffsiteBackup, OffsiteReason, OffsiteSettings } from "@/lib/types";
import { FingerprintCheck, keyCommand, SetupCode } from "./offsite-backup-instructions";

type Reply =
  | { status: "ok" }
  | { status: "key"; publicKey: string }
  | { status: "confirm"; fingerprint: string }
  | { status: "failed"; reason: OffsiteReason };

async function write(method: "POST" | "PUT" | "DELETE", body?: { settings: OffsiteSettings; fingerprint?: string }) {
  const url = "/v1/admin/database-backup/offsite" + (method === "POST" ? "/key" : "");
  return parseJson<Reply>(await authFetch(url, {
    method, signal: AbortSignal.timeout(52_000),
    ...(body ? { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) } : {}),
  }));
}

const fields = [
  ["host", 253], ["port", 65535], ["username", 255], ["directory", 1024], ["daily", 90], ["limitGb", 2000],
] as const;
const button = "h-11 focus-visible:outline-offset-[-2px]";

export default function OffsiteDialog({ data, onClose }: { data: OffsiteBackup; onClose: () => void }) {
  const { t } = useLocaleText();
  const [settings, setSettings] = React.useState<OffsiteSettings>(data.settings ?? {
    host: "", port: 22, username: "", directory: "", daily: 14, limitGb: 20,
  });
  const [publicKey, setKey] = React.useState(data.publicKey);
  const [fingerprint, setFingerprint] = React.useState<string>();
  const [error, setError] = React.useState<OffsiteReason>();
  const [busy, setBusy] = React.useState(false);
  const [copied, setCopied] = React.useState<boolean>();
  const result = React.useRef<HTMLDivElement>(null);
  const command = keyCommand(publicKey);

  React.useEffect(() => {
    if (publicKey) return;
    let closed = false;
    write("POST").then(reply => {
      if (closed) return;
      if (reply.status === "key") setKey(reply.publicKey);
      else setError(reply.status === "failed" ? reply.reason : "save_failed");
    }).catch(() => { if (!closed) setError("save_failed"); });
    return () => { closed = true; };
  }, [publicKey]);

  React.useEffect(() => {
    if (fingerprint || error) result.current?.scrollIntoView({ block: "nearest" });
  }, [fingerprint, error]);

  async function submit(disable: boolean) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try {
      const reply = await (disable ? write("DELETE") : write("PUT", { settings, fingerprint }));
      if (reply.status === "ok") return onClose();
      if (reply.status === "confirm") setFingerprint(reply.fingerprint);
      if (reply.status === "failed") {
        setFingerprint(undefined);
        setError(reply.reason);
      }
    } catch {
      setError("timeout");
    } finally {
      setBusy(false);
    }
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  }

  return (
    <Modal.Backdrop isOpen onOpenChange={open => { if (!open && !busy) onClose(); }}>
      <Modal.Container placement="center">
        <Modal.Dialog className="light w-[min(560px,calc(100vw-2rem))] min-w-0 max-w-none bg-white text-slate-900">
          <Modal.CloseTrigger isDisabled={busy} />
          <form className="flex min-h-0 min-w-0 flex-col" onSubmit={event => { event.preventDefault(); void submit(false); }}>
            <Modal.Header><Modal.Heading>{t("version.offsite.title")}</Modal.Heading></Modal.Header>
            <Modal.Body className="grid max-h-[62dvh] min-w-0 grid-cols-1 gap-4 overflow-y-auto text-sm">
              <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
                {fields.map(([field, max]) => {
                  const value = settings[field];
                  const numeric = typeof value === "number";
                  return (
                    <label key={field} className="grid min-w-0 gap-1 font-medium">
                      {t(`version.offsite.${field}`)}
                      <Input name={field} required disabled={busy} autoComplete="off"
                        type={numeric ? "number" : "text"} value={numeric && !value ? "" : value}
                        min={numeric ? 1 : undefined} max={numeric ? max : undefined} maxLength={numeric ? undefined : max}
                        className="h-9 w-full min-w-0 rounded-lg border border-input bg-white focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                        onChange={event => {
                          setSettings({ ...settings, [field]: numeric ? Number(event.target.value) : event.target.value });
                          setFingerprint(undefined);
                          setError(undefined);
                        }}
                      />
                    </label>
                  );
                })}
              </div>
              <p className="text-xs leading-5 text-slate-600">{t("version.offsite.hint")}</p>
              <div className="grid min-w-0 grid-cols-1 gap-2">
                <p>{t("version.offsite.command")}</p>
                {command ? <>
                  <SetupCode>{command}</SetupCode>
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <Button type="button" variant="primary" className={button} onClick={copy}>{t("version.offsite.copy")}</Button>
                    {copied != null ? <span role="status" className="text-xs">{t(copied ? "version.offsite.copied" : "version.offsite.manual")}</span> : null}
                  </div>
                  <details className="min-w-0">
                    <summary className="cursor-pointer text-xs focus-visible:outline-offset-[-2px]">{t("version.offsite.publicKey")}</summary>
                    <SetupCode>{publicKey ?? ""}</SetupCode>
                  </details>
                </> : !error ? <p role="status">{t(publicKey ? "version.offsite.error.save_failed" : "version.offsite.generating")}</p> : null}
              </div>
              {data.enabled ? <p className="text-xs leading-5 text-slate-600">{t("version.offsite.disableHint")}</p> : null}
              <div ref={result} className="grid min-w-0 grid-cols-1 gap-2" aria-live="polite">
                {fingerprint ? <FingerprintCheck fingerprint={fingerprint} t={t} /> : null}
                {error ? <Alert status="danger">{t(`version.offsite.error.${error}`)}</Alert> : null}
              </div>
            </Modal.Body>
            <Modal.Footer className="flex flex-wrap gap-2">
              {data.enabled ? <Button type="button" variant="outline" className={button} isDisabled={busy} onClick={() => void submit(true)}>
                {t("version.offsite.disable")}
              </Button> : null}
              <Button type="submit" variant="primary" className={button} isDisabled={busy || !command}>
                {t(busy ? "version.offsite.testing" : fingerprint ? "version.offsite.confirm" : "version.offsite.save")}
              </Button>
            </Modal.Footer>
          </form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
