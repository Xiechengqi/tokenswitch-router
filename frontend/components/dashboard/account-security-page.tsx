"use client";

import { Alert, Button } from "@heroui/react";
import { KeyRound, LockKeyhole, RefreshCw, ShieldCheck, WalletCards } from "lucide-react";
import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { AccountDevices } from "@/components/dashboard/account-devices";
import { AccountSectionHeader } from "@/components/dashboard/account-section";
import { ApiTokenCard } from "@/components/dashboard/api-token-card";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { date, muted, tab, useAction, useWords } from "@/components/market/token/common";
import { providerName } from "@/components/market/token/suppliers";
import { getSecretProtection, markSecretReplaced, setSecretProtection, type SecretProtection } from "@/lib/api";
import { useLoginContextKey } from "@/lib/use-login-context";
import { getWalletSecurity, type WalletSecurity } from "@/lib/wallet-security-api";

/** Account & security: how scripts and people sign in. */
export function AccountSecurityPage() {
  const { t } = useLocaleText();
  const login = useLoginContextKey();
  const { session, openPasswordSettings } = useAuth();
  const password = session?.password;
  const [wallet, setWallet] = React.useState<WalletSecurity | null>(null);
  // Re-read after a password change: it may set the first password.
  const passwordVersion = password?.version;
  React.useEffect(() => {
    let active = true;
    getWalletSecurity().then((value) => { if (active) setWallet(value); }).catch(() => {});
    return () => { active = false; };
  }, [passwordVersion]);
  const walletStatus = !wallet ? null
    : !wallet.hasPassword ? t("account.security.walletNoPassword")
      : t("account.security.walletReady");

  // Preserve ordinary section anchors without a separate home-preference gate.
  React.useEffect(() => {
    const id = window.location.hash.slice(1);
    if (id) document.getElementById(id)?.scrollIntoView({ block: "start" });
  }, []);

  return (
    <div className="grid min-w-0 grid-cols-1 gap-6 [&>*]:min-w-0">
      <AccountSectionHeader icon={ShieldCheck} title={t("account.nav.security")} hint={t("account.security.hint")} />
      <ApiTokenCard />
      <KeyProtection key={login} />
      {password ? (
        <section aria-labelledby="sign-in-password-title" className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card p-4 sm:p-5">
          <div className="min-w-0">
            <h3 id="sign-in-password-title" className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <LockKeyhole className="h-4 w-4 text-muted-foreground" aria-hidden />
              {t("account.security.password")}
            </h3>
            <p className="mt-0.5 text-sm text-muted-foreground">
              {t(password.hasPassword ? "account.security.passwordSet" : "account.security.passwordUnset")}
            </p>
          </div>
          <Button variant="outline" onPress={openPasswordSettings}>
            <KeyRound className="h-4 w-4" aria-hidden />
            {t(password.hasPassword ? "auth.password.changeTitle" : "auth.password.setTitle")}
          </Button>
        </section>
      ) : null}
      <AccountDevices key={`${login}:${passwordVersion}`} openPassword={openPasswordSettings}
        passwordLabel={password && t(password.hasPassword ? "auth.password.changeTitle" : "auth.password.setTitle")} />
      {walletStatus ? (
        <section id="payment-confirmation" aria-labelledby="payment-confirmation-title" className="flex min-w-0 items-start gap-3 rounded-xl border border-border bg-card p-4 sm:p-5">
          <WalletCards className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
          <div className="min-w-0">
            <h3 id="payment-confirmation-title" className="text-sm font-semibold text-foreground">{t("account.security.walletTitle")}</h3>
            <p className="mt-0.5 text-sm text-muted-foreground">{walletStatus}</p>
          </div>
        </section>
      ) : null}
    </div>
  );
}

function KeyProtection() {
  const { t } = useLocaleText();
  const w = useWords();
  const [data, setData] = React.useState<SecretProtection>();
  const [revision, refresh] = React.useReducer(n => n + 1, 0);
  const [failed, setFailed] = React.useState(false);
  const task = useAction();
  React.useEffect(() => {
    const controller = new AbortController();
    setFailed(false);
    getSecretProtection(controller.signal).then(setData).catch(() => {
      if (!controller.signal.aborted) setFailed(true);
    });
    return () => controller.abort();
  }, [revision]);

  return (
    <section id="secret-protection" aria-labelledby="protection-title" className="grid min-w-0 scroll-mt-20 grid-cols-1 gap-3 rounded-xl border border-border bg-card p-4 sm:p-5">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 id="protection-title" className="mr-auto flex items-center gap-2 text-sm font-semibold">
          <ShieldCheck className="size-4" aria-hidden />{t("account.secretProtection.title")}
        </h3>
        <Button variant="ghost" size="sm" isIconOnly className="size-9" aria-label={t("common.reload")} isDisabled={task.busy} onPress={refresh}>
          <RefreshCw className="size-4" />
        </Button>
      </div>
      {failed ? <Alert status="danger">{t("account.secretProtection.failed")}</Alert> : null}
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
      {data ? <>
        <div role="group" aria-labelledby="protection-title" className="flex flex-wrap gap-1">
          {[false, true].map(block => (
            <button key={String(block)} type="button" className={tab(block === data.block)} aria-pressed={block === data.block}
              disabled={task.busy || block === data.block} onClick={() => void task.run(async () => {
                await setSecretProtection(block);
                setData({ ...data, block });
              })}>
              {t(block ? "account.secretProtection.block" : "account.secretProtection.notify")}
            </button>
          ))}
        </div>
        <p className={muted}>{t("account.secretProtection.hint")}</p>
        {data.items.length ? (
          <ul className="min-w-0 divide-y divide-slate-200 border-t border-slate-200">
            {data.items.map(item => (
              <li key={item.id} className="flex min-w-0 flex-wrap items-center gap-3 pt-3 not-last:pb-3">
                <div className="grid min-w-0 flex-1 basis-60 gap-1 text-sm [overflow-wrap:anywhere]">
                  <p className="font-medium">{item.kind} <code>{item.masked}</code></p>
                  <p>{t(item.share ? "account.secretProtection.share" : "account.secretProtection.supplier", { seller: item.seller, target: item.share ? item.target : providerName(item.target, w) })}</p>
                  <div className="flex flex-wrap gap-x-3 text-xs leading-5 tabular-nums text-slate-600">
                    <span>{t("account.secretProtection.first")} {date(item.firstMs)}</span>
                    <span>{t("account.secretProtection.last")} {date(item.lastMs)}</span>
                    <span>{t("account.secretProtection.count", { count: item.count })}</span>
                  </div>
                </div>
                {item.kind === "TokenSwitch" && (
                  <a className="text-xs text-accent hover:underline" href={item.masked.startsWith("tm_live_") ? "/token-market/?view=keys" : "#api-token-title"}>
                    {t("account.apiKeys.disable")}
                  </a>
                )}
                <Button variant="outline" size="sm" className="h-9" isDisabled={task.busy} onPress={() => void task.run(async () => {
                  await markSecretReplaced(item.id);
                  setData({ ...data, items: data.items.filter(row => row.id !== item.id) });
                })}>{t("account.secretProtection.replaced")}</Button>
              </li>
            ))}
          </ul>
        ) : <p className={muted}>{t("account.secretProtection.empty")}</p>}
      </> : !failed && <p role="status" className={muted}>{t("common.loading")}</p>}
    </section>
  );
}
