"use client";

import * as React from "react";
import { onlineRequest } from "@/lib/online-client-market";
import { authFetch, readAuthState } from "@/lib/auth";
import { loginContextKey } from "@/lib/password-auth";
import type { ConsoleWindowKind } from "./client-console-manager";

export function useClientFrame(
  frameRef: React.RefObject<HTMLIFrameElement | null>,
  { clientId, kind, url, reloadKey }: { clientId: string; kind: ConsoleWindowKind; url: string; reloadKey: number },
  report?: (state: "waiting" | "ready" | "failed" | "legacy") => void,
) {
  const [src, setSrc] = React.useState<string>();

  React.useEffect(() => {
    let target: URL;
    try { target = new URL(url); }
    catch { setSrc(url); return; }
    target.searchParams.set("embed", "1");
    target.searchParams.set("routerOrigin", globalThis.window.location.origin);
    // Authentication finishes before the terminal navigation reaches its gate.
    target.searchParams.set("view", "providers");
    setSrc(target.toString());
    const origin = target.origin;
    let active = true;
    const login = readAuthState();
    const current = () => active && loginContextKey(login) === loginContextKey(readAuthState());
    let handshakeSeen = false;
    let expectedNonce = "";
    report?.("waiting");
    const milestones = new Set<string>();
    const milestone = (event: "ready" | "provider" | "load_failed") => {
      if (!current() || !report || milestones.has(event)) return;
      milestones.add(event);
      void onlineRequest("leases/" + encodeURIComponent(clientId) + "/onboarding", "POST", { event }).catch(() => {});
    };
    const fail = () => {
      if (!current()) return;
      report?.("failed");
      milestone("load_failed");
    };
    const timeout = window.setTimeout(fail, 15_000);
    const pending = new Map<string, Promise<unknown>>();
    const onMessage = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow || event.origin !== origin || !current()) return;
      if (expectedNonce && event.data?.nonce === expectedNonce && event.data.leaseId === clientId) {
        if (event.data.type === "cc-client-workspace-provider") milestone("provider");
        if (event.data.type === "cc-client-workspace-ready") {
          clearTimeout(timeout);
          report?.("ready");
          milestone("ready");
        }
        return;
      }
      if (event.data?.type !== "cc-client-login-request" || typeof event.data.nonce !== "string"
        || !/^[0-9a-f-]{36}$/i.test(event.data.nonce)) return;
      const nonce = event.data.nonce;
      handshakeSeen = true;
      if (pending.has(nonce)) return;
      const supportsReady = event.data.workspaceReady === true;
      expectedNonce = "";
      const request = (async () => {
        try {
          const response = await authFetch("/v1/auth/client-web-tickets", {
            method: "POST", headers: { "content-type": "application/json" },
            body: JSON.stringify({ installationId: clientId, kind, nonce }),
          }, login);
          const data = response.ok ? await response.json() : null;
          if (current() && event.source === frameRef.current?.contentWindow) {
            if (data?.origin !== origin || !data.ticket) fail();
            else if (!supportsReady) {
              clearTimeout(timeout);
              report?.("legacy");
            } else expectedNonce = nonce;
            frameRef.current?.contentWindow?.postMessage({
              type: "cc-client-login-ticket", nonce, kind,
              ticket: data?.origin === origin ? data.ticket : null,
            }, origin);
          }
        } catch {
          if (!current()) return;
          fail();
          frameRef.current?.contentWindow?.postMessage({ type: "cc-client-login-ticket", nonce, kind, ticket: null }, origin);
        } finally { pending.delete(nonce); }
      })();
      pending.set(nonce, request);
    };
    const onAuthChanged = () => {
      if (active && !current()) {
        active = false;
        clearTimeout(timeout);
        frameRef.current?.contentWindow?.postMessage({ type: "cc-client-login-reset" }, origin);
      }
    };
    globalThis.window.addEventListener("message", onMessage);
    globalThis.window.addEventListener("router-auth-changed", onAuthChanged);
    globalThis.window.addEventListener("storage", onAuthChanged);
    const legacyFallback = globalThis.window.setTimeout(() => {
      if (active && !handshakeSeen && kind === "terminal") setSrc(url);
    }, 5_000);
    return () => {
      clearTimeout(timeout);
      active = false;
      globalThis.window.clearTimeout(legacyFallback);
      globalThis.window.removeEventListener("message", onMessage);
      globalThis.window.removeEventListener("router-auth-changed", onAuthChanged);
      globalThis.window.removeEventListener("storage", onAuthChanged);
    };
  }, [frameRef, clientId, kind, url, reloadKey, report]);

  return src;
}
