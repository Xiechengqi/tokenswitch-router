"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, getShareRentalOrderStatus, recordShareOnboarding } from "@/lib/api";
import { shareMarketTenantHref } from "@/lib/dashboard-nav";
import { canConnectShare, connectRequested, readConnectIntent } from "@/lib/share-onboarding";
import type { ShareView } from "@/lib/types";
import { useLoginContextKey } from "@/lib/use-login-context";
import { useDashboardData } from "./dashboard-data";

function consumeIntent() {
  const url = new URL(location.href);
  if (url.searchParams.get("action") !== "connect") return;
  url.searchParams.delete("action");
  url.searchParams.delete("rental");
  url.searchParams.delete("imageTest");
  url.searchParams.delete("imageTransport");
  url.searchParams.delete("imageProvider");
  url.searchParams.delete("chatModel");
  history.replaceState(history.state, "", url);
}

export function useRentalConnect(mine: ShareView[], email: string, open: (share: ShareView, image?: import("@/lib/share-onboarding").ImageTestIntent) => void) {
  const { t } = useLocaleText();
  const { refresh, stale, error } = useDashboardData();
  const login = useLoginContextKey();
  const [intent, setIntent] = React.useState<ReturnType<typeof readConnectIntent>>(null);
  const [phase, setPhase] = React.useState<"waiting" | "authorized" | "invalid" | "timeout">("waiting");
  const [attempt, retry] = React.useReducer((n: number) => n + 1, 0);
  const [pin, setPin] = React.useState("");
  const cancel = React.useCallback(() => {
    consumeIntent();
    setIntent(null);
    setPin("");
  }, []);
  React.useEffect(() => {
    const receive = () => {
      const target = readConnectIntent(location.search);
      if (!target) return;
      setPhase("waiting");
      setIntent(target);
      setPin(target.shareId);
    };
    receive();
    window.addEventListener(connectRequested, receive);
    return () => window.removeEventListener(connectRequested, receive);
  }, []);
  const previousLogin = React.useRef(login);
  React.useEffect(() => {
    if (previousLogin.current !== login) cancel();
    previousLogin.current = login;
  }, [cancel, login]);

  const share = mine.find((s) => s.shareId === intent?.shareId);
  React.useEffect(() => {
    if (!intent || !email) return;
    const controller = new AbortController();
    const { signal } = controller;
    let timer: number;
    let tries = 0;
    let authorized = !intent.subscriptionId;
    setPhase("waiting");
    const check = async () => {
      if (signal.aborted) return;
      if (intent.subscriptionId && !authorized) {
        try {
          const order = await getShareRentalOrderStatus(intent.subscriptionId, signal);
          if (signal.aborted) return;
          if (
            order.subscriptionId !== intent.subscriptionId ||
            (order.shareId && order.shareId !== intent.shareId) ||
            order.state === "inactive" ||
            order.state === "failed"
          ) {
            setPhase("invalid");
            return;
          }
          authorized = order.state === "ready";
        } catch (error) {
          if (signal.aborted) return;
          if (error instanceof ApiError && [401, 403, 404].includes(error.status)) {
            setPhase("invalid");
            return;
          }
        }
      }
      if (authorized) {
        await refresh();
        if (signal.aborted) return;
        setPhase("authorized");
      }
      timer = window.setTimeout(check, [1000, 2000, 4000][tries++] ?? 5000);
    };
    const timeout = window.setTimeout(() => {
      controller.abort();
      clearTimeout(timer);
      setPhase((current) => (current === "invalid" ? current : "timeout"));
      if (authorized) recordShareOnboarding(intent.shareId, "load_failed");
    }, 20000);
    void check();
    return () => {
      controller.abort();
      clearTimeout(timer);
      clearTimeout(timeout);
    };
  }, [attempt, email, intent, refresh]);

  const noticeRef = React.useRef<HTMLDivElement>(null);
  React.useEffect(() => {
    if (intent) noticeRef.current?.scrollIntoView({ block: "center" });
  }, [intent]);
  React.useEffect(() => {
    if (
      !email ||
      !intent ||
      !share ||
      phase !== "authorized" ||
      stale ||
      error ||
      !canConnectShare(share) ||
      share.shareStatus !== "active" ||
      !share.subdomain
    )
      return;
    // A same-page checkout may still be finishing its modal exit animation.
    let timer: number;
    const started = performance.now();
    const present = () => {
      const card = document.querySelector<HTMLElement>(`[data-share-id="${CSS.escape(share.shareId)}"]`);
      if (!card || readConnectIntent(location.search)?.shareId !== share.shareId) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]') && performance.now() - started < 600) {
        timer = window.setTimeout(present, 100);
        return;
      }
      if (document.hidden || document.querySelector('[role="dialog"][aria-modal="true"]')) {
        cancel();
        return;
      }
      consumeIntent();
      setIntent(null);
      card.scrollIntoView({ block: "center" });
      card.querySelector<HTMLButtonElement>("[data-connect-share]")?.focus({ preventScroll: true });
      open(share, intent.autoImage);
    };
    const frame = requestAnimationFrame(present);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, [email, intent, phase, share, stale, error, open, cancel]);

  const failed = phase === "timeout" || phase === "invalid";
  const notice = intent && (
    <div
      ref={noticeRef}
      role="status"
      className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm"
    >
      <span className="flex-1">
        {t(
          !email
            ? "dashboard.connectDialog.loginRequired"
            : phase === "invalid"
              ? "onboard.invalid"
              : failed
                ? "onboard.timeout"
                : "onboard.sync",
        )}
      </span>
      {!email && (
        <Button
          variant="primary"
          size="sm"
          onPress={() => window.dispatchEvent(new Event("router-open-login"))}
        >
          {t("dashboard.connectDialog.loginAction")}
        </Button>
      )}
      {failed && (
        <Button variant="primary" size="sm" onPress={retry}>
          {t("common.retry")}
        </Button>
      )}
      {!intent.autoImage && <a href={shareMarketTenantHref(intent.subscriptionId)} className="button button--outline h-9">
        {t("shareRent.receipt.open")}
      </a>}
      <Button variant="ghost" size="sm" onPress={cancel}>
        {t("common.close")}
      </Button>
    </div>
  );
  return { notice, pin, cancel };
}
