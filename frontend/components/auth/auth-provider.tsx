"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  ensureAuthDeviceIdentity,
  logoutSession,
  readAuthState,
  refreshAccessToken,
  sessionStatus,
  syncLoginRequests,
  type AuthState,
} from "@/lib/auth";
import type { AuthResult, SessionStatus } from "@/lib/types";
import { loginContextKey, shouldPromptForPassword } from "@/lib/password-auth";
import { useLoginContextKey } from "@/lib/use-login-context";
import type { PasswordDialog as PasswordDialogComponent } from "./password-dialog";
import type { FinancialConfirmDialog as FinancialConfirmDialogComponent } from "./financial-confirm-dialog";
import { lazyModule } from "@/components/common/lazy-module";

type AuthContextValue = {
  session: SessionStatus | null;
  loading: boolean;
  sessionWarning: boolean;
  pendingEmail: string | null;
  refresh: () => Promise<void>;
  logout: () => Promise<void>;
  openPasswordSettings: () => void;
  emailLoginCompleted: (result: AuthResult, resetIntent?: boolean) => void;
  passwordSettingsOpen: boolean;
};

type PasswordDialogProps = React.ComponentProps<typeof PasswordDialogComponent>;
type FinancialConfirmProps = React.ComponentProps<typeof FinancialConfirmDialogComponent>;
const [LazyPasswordDialog] = lazyModule<PasswordDialogProps>(async () => (await import("./password-dialog")).PasswordDialog);
const [LazyFinancialConfirmDialog] = lazyModule<FinancialConfirmProps>(async () => (await import("./financial-confirm-dialog")).FinancialConfirmDialog, { quiet: true, regions: ["settings"] });

const AuthContext = React.createContext<AuthContextValue | null>(null);
const retrySeconds = [1, 2, 4, 8, 15];

// A password change replaces the login epoch. Keep the confirmed user across
// that change, but never trust the email left behind by a rejected renewal.
function sameUser(login: AuthState, session?: SessionStatus | null) {
  return (login.accessToken || login.refreshToken) && login.email &&
    session?.authenticated && session.user?.email === login.email;
}

export function AuthProvider({ children }: { children: React.ReactNode }) {
  const { t } = useLocaleText();
  const actor = useLoginContextKey();
  const [status, setStatus] = React.useState<{
    actor: string;
    session?: SessionStatus | null; // undefined until checked, null on a failed guest check
    warning?: boolean;
  }>();
  const local = status && readAuthState();
  // The store can change before our storage event handler runs.
  const current = status?.actor === actor || (local && sameUser(local, status?.session)) ? status : undefined;
  const session = current?.session ?? null;
  const loading = current?.session === undefined;
  const sessionWarning = !!current?.warning;
  const pendingEmail = loading && (!local || local.accessToken || local.refreshToken) ? local?.email || "" : null;
  const [passwordTarget, setPasswordTarget] = React.useState<string | null>(null);
  const [passwordMounted, setPasswordMounted] = React.useState(false);
  const promptedLogin = React.useRef<string | null>(null);
  const checkRef = React.useRef(() => Promise.resolve());
  const refresh = React.useCallback(() => checkRef.current(), []);

  React.useEffect(() => {
    if (passwordTarget) setPasswordMounted(true);
  }, [passwordTarget]);

  React.useEffect(() => {
    let login = readAuthState();
    let key = loginContextKey(login);
    let pending: Promise<void> | undefined;
    let timer: number | undefined;
    let failures = 0;
    let failedRenewal: { timedOut: boolean } | undefined;

    function retryLater(timedOut: boolean) {
      const delay = retrySeconds[failures++] ?? 30;
      if (timedOut || failures > 1) {
        setStatus(previous => previous && !previous.warning ? { ...previous, warning: true } : previous);
      }
      // A lost refresh response may have rotated the token on the server.
      // Leave room inside its 30s grace period even at maximum backoff.
      timer = window.setTimeout(check, 1000 * (failedRenewal?.timedOut ? Math.min(delay, 15) : delay));
    }

    function check(): Promise<void> {
      if (pending) return pending;
      if (key !== loginContextKey(readAuthState())) return Promise.resolve();
      window.clearTimeout(timer);
      timer = undefined;
      const active = () => pending === task && key === loginContextKey(readAuthState());
      const run = async () => {
        if (!active()) return;
        if (failedRenewal) {
          failedRenewal = undefined;
          if (!await refreshAccessToken() || !active()) return;
        }
        const identity = ensureAuthDeviceIdentity();
        if (login.accessToken) void identity.catch(() => undefined);
        else await identity;
        if (!active()) return;
        const next = await sessionStatus();
        if (!active()) return;
        // A still-valid Bearer can confirm /me even when early renewal failed.
        const retrying = !!failedRenewal;
        if (!retrying) failures = 0;
        const actor = key;
        setStatus(previous => {
          const warning = retrying && !!previous?.warning;
          if (previous?.actor === actor && JSON.stringify(previous.session) === JSON.stringify(next)) {
            return previous.warning && !warning ? { ...previous, warning } : previous;
          }
          return { actor, session: next, warning };
        });
        setPasswordTarget(target => next.authenticated && next.user?.id === target ? target : null);
      };
      const task: Promise<void> = Promise.resolve().then(run).catch(error => {
        if (!active() || failedRenewal) return;
        if (login.accessToken || login.refreshToken) retryLater(error?.name === "TimeoutError" || error?.name === "AbortError");
        else setStatus({ actor: key, session: null });
      }).finally(() => {
        if (!active()) return;
        pending = undefined;
        if (failedRenewal) retryLater(failedRenewal.timedOut);
      });
      pending = task;
      return task;
    }

    const renewalFailed = (event: Event) => {
      if (key !== loginContextKey(readAuthState())) return;
      failedRenewal = { timedOut: (event as CustomEvent<boolean>).detail };
      if (!pending && !timer) retryLater(failedRenewal.timedOut);
    };
    const wake = (event: Event) => {
      if (timer && (event.type === "online" || document.visibilityState !== "hidden")) void check();
    };
    const reset = () => {
      window.clearTimeout(timer);
      timer = undefined;
      pending = undefined;
      failedRenewal = undefined;
      failures = 0;
    };
    syncLoginRequests(login);
    setStatus({ actor: key });
    checkRef.current = check;
    void check();
    const handler = () => {
      const next = readAuthState();
      const actor = loginContextKey(next);
      syncLoginRequests(next);
      const signedOut = !next.accessToken && !next.refreshToken;
      if (actor !== key || (signedOut && login.refreshToken)) {
        reset();
        key = actor;
        if (signedOut || login.email !== next.email) setPasswordTarget(null);
        setStatus(previous => sameUser(next, previous?.session) ? { ...previous, actor } : { actor });
      } else if (login.accessToken !== next.accessToken || login.refreshToken !== next.refreshToken) {
        // The new credentials need their own check, even if /me was pending.
        pending = undefined;
        failedRenewal = undefined;
        // A newly usable Bearer can unblock the dashboard before the first /me.
        setStatus(previous => sameUser(next, previous?.session) ? previous : { actor, warning: previous?.warning });
      }
      login = next;
      void check();
    };
    window.addEventListener("router-auth-refresh-failed", renewalFailed);
    window.addEventListener("online", wake);
    window.addEventListener("focus", wake);
    document.addEventListener("visibilitychange", wake);
    window.addEventListener("router-auth-changed", handler);
    const storageHandler = (event: StorageEvent) => {
      if (event.key === null || event.key === "tokenswitch_router_auth_v2") handler();
    };
    window.addEventListener("storage", storageHandler);
    return () => {
      reset();
      checkRef.current = () => Promise.resolve();
      window.removeEventListener("router-auth-refresh-failed", renewalFailed);
      window.removeEventListener("online", wake);
      window.removeEventListener("focus", wake);
      document.removeEventListener("visibilitychange", wake);
      window.removeEventListener("router-auth-changed", handler);
      window.removeEventListener("storage", storageHandler);
    };
  }, []);

  const logout = React.useCallback(async () => {
    setPasswordTarget(null);
    await logoutSession();
  }, []);

  const emailLoginCompleted = React.useCallback(
    (result: AuthResult, resetIntent = false) => {
      const event = result.password?.loginEventId;
      if (
        !event ||
        readAuthState().email !== result.user.email ||
        promptedLogin.current === event ||
        !shouldPromptForPassword(result, resetIntent)
      )
        return;
      promptedLogin.current = event;
      setPasswordTarget(result.user.id);
    },
    [],
  );
  const openPasswordSettings = React.useCallback(() => {
    if (session?.authenticated && session.password)
      setPasswordTarget(session.user?.id || null);
  }, [session]);
  const passwordSettingsOpen =
    !!passwordTarget &&
    session?.user?.id === passwordTarget &&
    !!session.authenticated;
  return (
    <AuthContext.Provider
      value={{
        session,
        loading,
        pendingEmail,
        sessionWarning,
        refresh,
        logout,
        openPasswordSettings,
        emailLoginCompleted,
        passwordSettingsOpen,
      }}
    >
      {sessionWarning && (
        <div className="mx-auto w-[calc(100%-2rem)] max-w-7xl pt-3">
          <Alert status="warning" role="status" className="items-center gap-3 text-sm">
            <span className="min-w-0 flex-1">{t("auth.reconnecting")}</span>
            <Button size="sm" variant="primary" className="h-9 shrink-0 rounded-lg focus-visible:outline-offset-[-2px]" onPress={refresh}>
              {t("common.retry")}
            </Button>
          </Alert>
        </div>
      )}
      {children}
      <LazyFinancialConfirmDialog key={session?.user?.id} onPasswordRequired={openPasswordSettings} />
      {passwordMounted ? <LazyPasswordDialog
        open={passwordSettingsOpen}
        onOpenChange={(open) => {
          if (!open) setPasswordTarget(null);
        }}
      /> : null}
    </AuthContext.Provider>
  );
}

export function useAuth() {
  const value = React.useContext(AuthContext);
  if (!value) throw new Error("useAuth must be used within AuthProvider");
  return value;
}
