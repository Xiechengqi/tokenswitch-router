"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useClientFrame } from "../client-console/use-client-frame";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { PolicyEditorContext } from "./share-policy-editors";

const channel = "cc-share-model-policy-v1";
type Pending = { id: string; resolve: () => void; reject: (reason: Error) => void };

export function SharePolicyFrame({ shareId, bundle, summary }: {
  shareId: string; bundle: string; summary: React.ReactNode;
}) {
  const { client, register, disabled } = React.useContext(PolicyEditorContext)!;
  const { locale, t } = useLocaleText();
  const frame = React.useRef<HTMLIFrameElement>(null);
  const pending = React.useRef<Pending | null>(null);
  const [reloadKey, retry] = React.useReducer((n: number) => n + 1, 0);
  const [state, setState] = React.useState<"loading" | "ready" | "unavailable">("loading");
  const [height, setHeight] = React.useState(200);
  const target = React.useMemo(() => {
    const url = new URL(client.url);
    url.searchParams.set("policyShare", shareId);
    url.searchParams.set("policyBundle", bundle);
    url.searchParams.set("policyLocale", locale);
    return url;
  }, [client.url, shareId, bundle, locale]);
  const src = useClientFrame(frame, { clientId: client.clientId, kind: "console", url: target.href, reloadKey });
  const unavailable = t("dashboard.providerFilter.unavailable");
  React.useEffect(() => {
    let dirty = false;
    let valid = true;
    let timeout: ReturnType<typeof setTimeout>;
    const save = () => new Promise<void>((resolve, reject) => {
      const child = frame.current?.contentWindow;
      if (!child || pending.current) { reject(new Error(unavailable)); return; }
      const id = crypto.randomUUID();
      pending.current = { id, resolve, reject };
      timeout = setTimeout(() => {
        pending.current = null;
        reject(new Error(unavailable));
      }, 60_000);
      child.postMessage({ channel, type: "save", shareId, bundleId: bundle, requestId: id }, target.origin);
    });
    const fail = () => {
      setState("unavailable");
      clearTimeout(timeout);
      pending.current?.reject(new Error(unavailable));
      pending.current = null;
      register(bundle, dirty ? { dirty, valid: false, save } : null);
    };
    setState("loading");
    const loading = setTimeout(fail, 15_000);
    const receive = (event: MessageEvent) => {
      const msg = event.data;
      if (!frame.current?.contentWindow || event.source !== frame.current.contentWindow || event.origin !== target.origin
        || msg?.channel !== channel || msg.shareId !== shareId || msg.bundleId !== bundle) return;
      if (msg.type === "state" && typeof msg.dirty === "boolean" && typeof msg.valid === "boolean" && Number.isFinite(msg.height)) {
        clearTimeout(loading);
        dirty = msg.dirty;
        valid = msg.valid;
        register(bundle, { dirty, valid, save });
        setState("ready");
        setHeight(Math.max(40, Math.ceil(msg.height)));
      } else if (msg.type === "unavailable") {
        clearTimeout(loading);
        fail();
      } else if (msg.type === "result" && pending.current && msg.requestId === pending.current.id) {
        clearTimeout(timeout);
        if (msg.ok === true) {
          dirty = false;
          register(bundle, { dirty, valid, save });
          pending.current.resolve();
        } else {
          pending.current.reject(new Error(typeof msg.message === "string" ? msg.message : unavailable));
        }
        pending.current = null;
      }
    };
    window.addEventListener("message", receive);
    return () => {
      window.removeEventListener("message", receive);
      clearTimeout(loading);
      clearTimeout(timeout);
      pending.current?.reject(new Error(unavailable));
      pending.current = null;
      register(bundle, null);
    };
  }, [bundle, client.clientId, register, reloadKey, shareId, target, unavailable]);

  return (
    <div className="grid min-w-0 gap-2">
      {state !== "ready" && <>{summary}
        {state === "unavailable" ? <div className="flex flex-wrap items-center gap-2 text-xs text-slate-600" role="status">
          {unavailable}
          <Button size="sm" variant="outline" isDisabled={disabled} onPress={retry}>{t("common.retry")}</Button>
        </div> : <span role="status" className="text-xs text-slate-600">{t("common.loading")}</span>}
      </>}
      <iframe key={reloadKey} ref={frame} src={src} title={t("dashboard.providerFilter.title") + " · " + bundle}
        hidden={state !== "ready"} inert={disabled || state !== "ready"} sandbox="allow-scripts allow-same-origin"
        referrerPolicy="same-origin" className="w-full border-0" style={{ height }} />
    </div>
  );
}
