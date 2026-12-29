"use client";

import * as React from "react";
import type { CoreShareApp } from "@/lib/share-app";
import { Button } from "@heroui/react";
import { useClientFrame } from "../client-console/use-client-frame";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { PolicyEditorContext } from "./share-policy-editors";
import { readPolicyNotice, type PolicyNotice, type PolicyReview } from "./share-policy-review";

const channel = "cc-share-model-policy-v1";
type Pending = { id: string; resolve: () => void; reject: (reason: Error) => void };

export type ShareInterfaceState = Partial<Record<CoreShareApp, {
  providerId: string; enabled: boolean; locked: boolean; providerDisabled: boolean;
}>>;

export function SharePolicyFrame({ shareId, bundle, summary, legacyControls, apps, onToggle }: {
  shareId: string; bundle: string; summary: React.ReactNode; legacyControls: React.ReactNode;
  apps: ShareInterfaceState; onToggle: (app: CoreShareApp, enabled: boolean) => void;
}) {
  const { client, register, disabled } = React.useContext(PolicyEditorContext)!;
  const { locale, t } = useLocaleText();
  const frame = React.useRef<HTMLIFrameElement>(null);
  const pending = React.useRef<Pending | null>(null);
  const [reloadKey, retry] = React.useReducer((n: number) => n + 1, 0);
  const [state, setState] = React.useState<"loading" | "legacy" | "integrated" | "unavailable">("loading");
  const [height, setHeight] = React.useState(200);
  const target = React.useMemo(() => {
    const url = new URL(client.url);
    url.searchParams.set("policyShare", shareId);
    url.searchParams.set("policyBundle", bundle);
    url.searchParams.set("policyLocale", locale);
    url.searchParams.set("policyLayout", "interfaces");
    return url;
  }, [client.url, shareId, bundle, locale]);
  const src = useClientFrame(frame, { clientId: client.clientId, kind: "console", url: target.href, reloadKey });
  const unavailable = t("dashboard.providerFilter.unavailable");
  const controls = React.useRef({ apps, onToggle, disabled });
  React.useLayoutEffect(() => { controls.current = { apps, onToggle, disabled }; }, [apps, onToggle, disabled]);
  const interfaceState = JSON.stringify(apps);
  const sendInterfaces = React.useCallback(() => {
    frame.current?.contentWindow?.postMessage({ channel, shareId, bundleId: bundle, type: "interfaces", apps: controls.current.apps }, target.origin);
  }, [shareId, bundle, target]);
  React.useEffect(() => {
    if (state === "integrated") sendInterfaces();
  }, [state, interfaceState, sendInterfaces]);
  React.useEffect(() => {
    let integrated = false;
    let dirty = false;
    let valid = true;
    let review: PolicyReview | undefined;
    let reviewing: { id: string; finish: (notice?: PolicyNotice) => void } | undefined;
    const ask: PolicyReview = (closing) => new Promise((resolve) => {
      const child = frame.current?.contentWindow;
      if (!child || reviewing) return resolve(undefined);
      const id = crypto.randomUUID();
      const finish = (notice?: PolicyNotice) => {
        clearTimeout(timer);
        reviewing = undefined;
        resolve(notice);
      };
      const timer = setTimeout(finish, 10_000);
      reviewing = { id, finish };
      try {
        child.postMessage({ channel, type: "review", shareId, bundleId: bundle, requestId: id, closing }, target.origin);
      } catch {
        finish();
      }
    });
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
      integrated = false;
      setState("unavailable");
      reviewing?.finish();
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
      if (msg.type === "requestInterfaces") {
        sendInterfaces();
      } else if (msg.type === "setInterface" && integrated && !pending.current && !controls.current.disabled) {
        const app = msg.app;
        if ((app !== "claude" && app !== "codex" && app !== "gemini") || typeof msg.enabled !== "boolean") return;
        const row = controls.current.apps[app as CoreShareApp];
        if (row && !row.locked && row.providerId === msg.providerId) controls.current.onToggle(app, msg.enabled);
      } else if (msg.type === "state" && typeof msg.dirty === "boolean" && typeof msg.valid === "boolean" && Number.isFinite(msg.height)) {
        clearTimeout(loading);
        dirty = msg.dirty;
        valid = msg.valid;
        review = msg.review === true ? ask : undefined;
        register(bundle, { dirty, valid, save, review });
        integrated = msg.layout === "interfaces";
        setState(integrated ? "integrated" : "legacy");
        setHeight(Math.max(40, Math.ceil(msg.height)));
      } else if (msg.type === "unavailable") {
        clearTimeout(loading);
        fail();
      } else if (msg.type === "review" && reviewing && msg.requestId === reviewing.id) {
        reviewing.finish(readPolicyNotice(msg.notice));
      } else if (msg.type === "result" && pending.current && msg.requestId === pending.current.id) {
        clearTimeout(timeout);
        if (msg.ok === true) {
          dirty = false;
          register(bundle, { dirty, valid, save, review });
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
      reviewing?.finish();
      clearTimeout(loading);
      clearTimeout(timeout);
      pending.current?.reject(new Error(unavailable));
      pending.current = null;
      register(bundle, null);
    };
  }, [bundle, client.clientId, register, reloadKey, shareId, target, unavailable, sendInterfaces]);

  const ready = state === "integrated" || state === "legacy";
  return (
    <div className="grid min-w-0 gap-2">
      {state === "legacy" && legacyControls}
      {!ready && <>{summary}
        {state === "unavailable" ? <div className="flex flex-wrap items-center gap-2 text-xs text-slate-600" role="status">
          {unavailable}
          <Button size="sm" variant="outline" isDisabled={disabled} onPress={retry}>{t("common.retry")}</Button>
        </div> : <span role="status" className="text-xs text-slate-600">{t("common.loading")}</span>}
      </>}
      <iframe key={reloadKey} ref={frame} src={src} title={t("dashboard.providerFilter.title") + " · " + bundle}
        hidden={!ready} inert={disabled || !ready} sandbox="allow-scripts allow-same-origin"
        referrerPolicy="same-origin" className="w-full border-0" style={{ height }} />
    </div>
  );
}
