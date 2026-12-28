"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  AuthError, forgetBrowserAccount, getBrowserAccounts, switchBrowserAccount,
  type BrowserAccount, type BrowserAccounts,
} from "@/lib/auth";
import { useLoginContextKey } from "@/lib/use-login-context";

const empty: BrowserAccounts = { revision: "", accounts: [] };

export function useBrowserAccounts(enabled: boolean) {
  const { t } = useLocaleText();
  const actor = useLoginContextKey();
  const [snapshot, setSnapshot] = React.useState<{ actor: string; list: BrowserAccounts }>();
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const pending = React.useRef(false);
  const sequence = React.useRef(0);
  const list = snapshot?.actor === actor ? snapshot.list : empty;
  const refresh = React.useCallback(async () => {
    if (!enabled) return;
    const request = ++sequence.current;
    try {
      const data = await getBrowserAccounts();
      if (request === sequence.current) setSnapshot({ actor, list: data });
    } catch {
      if (request === sequence.current) setError(t("accounts.failed"));
    }
  }, [actor, enabled, t]);

  React.useEffect(() => {
    if (!enabled) return;
    setError("");
    void refresh();
    const changed = (event: StorageEvent) => {
      if (event.key === "tokenswitch_router_accounts_changed") void refresh();
    };
    window.addEventListener("storage", changed);
    return () => {
      sequence.current++;
      window.removeEventListener("storage", changed);
    };
  }, [enabled, refresh]);

  // Ask the same draft guards that protect a tab close. A synthetic event
  // checks for cancellation without causing a navigation or browser dialog.
  const mayLeave = () => window.dispatchEvent(new Event("beforeunload", { cancelable: true }))
    || window.confirm(t("accounts.unsaved"));

  async function run(action: () => Promise<void>, reauthenticate?: () => void) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
    } catch (cause) {
      if (cause instanceof AuthError && cause.code === "account_expired" && reauthenticate) {
        reauthenticate();
      } else {
        setError(t(cause instanceof AuthError && cause.code === "accounts_changed" ? "accounts.refresh" : "accounts.failed"));
      }
      void refresh();
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  function choose(account: BrowserAccount, signIn: (email: string) => void, done?: () => void | Promise<void>) {
    const login = () => signIn(account.email);
    if (account.expired) return login();
    if (!mayLeave()) return;
    void run(async () => {
      await switchBrowserAccount(account, list.revision);
      await done?.();
    }, login);
  }
  async function forget(account?: BrowserAccount) {
    const next = await forgetBrowserAccount(list, account);
    sequence.current++;
    setSnapshot({ actor, list: next });
    return next.accounts.length;
  }
  return { list, busy, error, setError, run, choose, forget, refresh, mayLeave };
}

export type AccountControls = ReturnType<typeof useBrowserAccounts>;
