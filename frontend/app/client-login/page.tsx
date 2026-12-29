"use client";

import { useEffect, useRef, useState } from "react";
import { Button, Input } from "@heroui/react";
import { Loader2, ShieldCheck } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AccountRow } from "@/components/auth/browser-accounts";
import { useBrowserAccounts } from "@/components/auth/use-browser-accounts";
import { PasswordField } from "@/components/auth/password-field";
import {
  AuthError,
  authFetch,
  loginWithPassword,
  readAuthState,
  requestEmailCode,
  sessionStatus,
  verifyEmailCode,
  type AuthDeviceIdentity,
} from "@/lib/auth";
import { loginErrorText, sameLoginContext } from "@/lib/password-auth";

type Target = {
  installationId: string;
  subdomain: string;
  /** The Router proxy marks a Client that still waits for its first sign-in. */
  claim: boolean;
  /** Older Clients hand off here to manage their local password. */
  password: boolean;
};

type Phase = "checking" | "form" | "launching" | "rejected" | "invalid";

const SUBDOMAIN = /^[a-z0-9-]{1,63}$/;

async function postJson(path: string, body: object, login: ReturnType<typeof readAuthState>) {
  const response = await authFetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }, login);
  if (!response.ok) throw new Error("denied");
  const data = await response.json();
  if (!sameLoginContext(login, readAuthState())) throw new Error("login changed");
  return data;
}

/**
 * The one place a Client owner signs in. Router credentials stay on this
 * origin; the Client only receives a single-use ticket. A Client's first
 * sign-in also claims it, so a pending Client always asks for a fresh sign-in
 * here and never relies on an older session.
 */
export default function ClientLogin() {
  const { locale, t } = useLocaleText();
  const tr = (zh: string, en: string) => (locale === "zh-CN" ? zh : en);
  const [target, setTarget] = useState<Target>();
  const [phase, setPhase] = useState<Phase>("checking");
  const [currentId, setCurrentId] = useState<string>();
  const [manual, setManual] = useState(false);
  const [reject, setReject] = useState(false);
  const allowSwitch = phase === "form" && !target?.claim && !target?.password && !reject;
  const accounts = useBrowserAccounts(allowSwitch);
  const [mode, setMode] = useState<"email" | "password">("email");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [identity, setIdentity] = useState<AuthDeviceIdentity>();
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState("");
  const [mailDown, setMailDown] = useState(false);
  const sent = useRef<{ address: string; identity: AuthDeviceIdentity }>(undefined);
  const started = useRef(false);

  const expectedOrigin = (subdomain: string) =>
    location.protocol + "//" + subdomain + "." + location.host;

  // Opens the Client with a single-use ticket posted from a top-level form,
  // which keeps the credential out of URLs and history.
  async function launch(next: Target, first: boolean, login = readAuthState()) {
    const nonce = crypto.randomUUID();
    const grant = await postJson("/v1/auth/client-web-tickets", {
      installationId: next.installationId,
      nonce,
      kind: "console",
    }, login);
    if (!grant.ticket || grant.origin !== expectedOrigin(next.subdomain)) {
      throw new Error("target changed");
    }
    setPhase("launching");
    const form = document.createElement("form");
    form.method = "post";
    form.action = grant.origin + "/web-api/auth/router-launch";
    // A tenant of a leased Client opens it as a lease window, never as owner.
    const fields: Record<string, string> = { ticket: String(grant.ticket), nonce };
    if (!grant.lease) fields.prompt = first ? "first" : next.password ? "password" : "none";
    for (const [name, value] of Object.entries(fields)) {
      const field = document.createElement("input");
      field.type = "hidden";
      field.name = name;
      field.value = value;
      form.append(field);
    }
    document.body.append(form);
    form.submit();
    form.remove();
  }

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const q = new URLSearchParams(location.search);
    const installationId = q.get("id");
    const subdomain = q.get("client");
    if (
      window.top !== window ||
      !installationId ||
      !subdomain ||
      !SUBDOMAIN.test(subdomain)
    ) {
      setPhase("invalid");
      return;
    }
    const password = q.get("password") === "1";
    const next = {
      installationId,
      subdomain,
      claim: q.get("claim") === "1",
      password,
    };
    const declining = q.get("reject") === "1" && !password;
    setTarget(next);
    setReject(declining);
    void (async () => {
      const status = await sessionStatus().catch(() => null);
      setCurrentId(status?.user?.id);
      if (status?.user?.email) setEmail(status.user.email);
      // A claimed Client opens straight away for its signed-in owner. A
      // pending Client, a decline or a password change always signs in again.
      if (status?.authenticated && !next.claim && !declining && !password) {
        try {
          await launch(next, false);
          return;
        } catch {
          // Signed in as someone else, or the Client changed: sign in again.
        }
      }
      setPhase("form");
    })();
  }, []);

  useEffect(() => {
    if (!seconds) return;
    const timer = setTimeout(() => setSeconds(seconds - 1), 1000);
    return () => clearTimeout(timer);
  }, [seconds]);

  const address = email.trim().toLowerCase();
  const signInError = (cause: unknown) =>
    cause instanceof AuthError ? loginErrorText(cause, t) : undefined;

  // Runs after a fresh sign-in on this page.
  async function finish() {
    if (!target) return;
    const login = readAuthState();
    let first = false;
    try {
      const result = await postJson("/v1/auth/client-activation", {
        installationId: target.installationId,
        subdomain: target.subdomain,
        reject,
      }, login);
      if (reject) {
        setPhase("rejected");
        return;
      }
      first = !!result.first;
    } catch (claimError) {
      // A Client that is already claimed may still open through its owner's
      // ticket; a pending Client or a decline must not continue.
      if (reject || target.claim) throw claimError;
    }
    await launch(target, first, login);
  }

  async function submit() {
    if (!target || busy || accounts.busy) return;
    setBusy(true);
    setError("");
    setMailDown(false);
    try {
      let signedIn;
      if (mode === "password") {
        try {
          signedIn = await loginWithPassword(address, password);
        } catch (loginError) {
          setError(
            signInError(loginError)
              ?? tr("邮箱或密码不正确。", "Email or password is incorrect."),
          );
          return;
        } finally {
          setPassword("");
        }
      } else if (!identity) {
        const result = await requestEmailCode(address);
        sent.current = { address, identity: result.identity };
        setIdentity(result.identity);
        setSeconds(60);
        return;
      } else {
        signedIn = await verifyEmailCode(address, code, identity);
      }
      try {
        await finish();
      } catch (cause) {
        if (reject) throw cause;
        // The sign-in worked, but this account cannot open the Client.
        sent.current = undefined;
        setIdentity(undefined);
        setCode("");
        setCurrentId(signedIn.user.id);
        setError(signInError(cause) ?? t("accounts.denied"));
      }
    } catch (cause) {
      setCode("");
      if (cause instanceof AuthError && cause.code === "email_code_unavailable") {
        // The code from the earlier email stays valid when a resend fails.
        if (sent.current?.address === address) {
          setIdentity(sent.current.identity);
          setError(t("auth.emailCode.resendFailed"));
          return;
        }
        setMailDown(true);
      }
      setError(
        signInError(cause) ?? tr(
          "请检查邮箱、验证码和设备地址，或稍后重试。",
          "Check the email, code and Client address, then try again.",
        ),
      );
    } finally {
      setBusy(false);
    }
  }

  const switchMode = (next: "email" | "password") => {
    if (busy || next === mode) return;
    setMode(next);
    setIdentity(undefined);
    setCode("");
    setPassword("");
    setError("");
  };

  const canChoose = allowSwitch && !manual && !identity
    && accounts.list.accounts.some(account => account.id !== currentId || account.expired);
  const signIn = (address = "") => {
    setEmail(address);
    setManual(true);
    setIdentity(undefined);
    setPassword("");
    setCode("");
    setError("");
    accounts.setError("");
  };

  const title =
    phase === "rejected"
      ? tr("已拒绝，隧道已关闭", "Declined and tunnel disabled")
      : reject
        ? tr("拒绝这台 Client", "Decline this Client")
        : target?.password
          ? tr("登录以管理密码", "Sign in to manage the password")
          : tr("登录 Client", "Sign in to your Client");

  const submitLabel =
    mode === "email" && !identity
      ? seconds
        ? seconds + "s"
        : tr("发送验证码", "Send code")
      : reject
        ? tr("确认拒绝并关闭隧道", "Decline and disable tunnel")
        : tr("登录", "Sign in");

  return (
    <main className="grid min-h-dvh place-items-center bg-slate-50 p-4">
      <section className="w-full max-w-md space-y-5 rounded-2xl border border-slate-300 bg-white p-6 shadow-sm">
        <div className="flex items-center gap-2 font-semibold text-slate-700">
          <ShieldCheck className="size-5 text-blue-700" aria-hidden />
          TokenSwitch Router
        </div>
        <h1 className="text-xl font-semibold text-slate-900">{title}</h1>
        {phase === "invalid" && (
          <p role="alert" className="text-sm text-red-700">
            {tr(
              "链接无效。请在新窗口打开 Client 地址。",
              "Invalid link. Open the Client URL in a new window.",
            )}
          </p>
        )}
        {(phase === "checking" || phase === "launching") && (
          <p className="flex items-center gap-2 text-sm text-slate-600" role="status">
            <Loader2 className="size-4 animate-spin" aria-hidden />
            {phase === "checking"
              ? tr("正在检查登录状态…", "Checking your sign-in…")
              : tr("正在打开 Client…", "Opening your Client…")}
          </p>
        )}
        {target && phase === "form" && (
          <>
            <p className="break-all rounded-lg bg-slate-100 p-3 font-mono text-sm text-slate-800">
              {target.subdomain}.{location.host}
            </p>
            <p className="text-sm leading-6 text-slate-600">
              {reject
                ? tr(
                    "登录后，这台 Client 的隧道会被关闭，且无法再用此安装身份连接。",
                    "After you sign in, this Client's tunnel is disabled and its installation identity is locked.",
                  )
                : tr(
                    "只登录你自己安装或信任的服务器，其管理员可能读取存入的供应商凭证。",
                    "Only sign in to a server you installed or trust. Its administrator may read saved provider credentials.",
                  )}
            </p>
            {allowSwitch && (accounts.error || (canChoose && error)) && (
              <p role="alert" className="text-sm text-red-700">{accounts.error || error}</p>
            )}
            {canChoose ? (
              <div className="grid min-w-0 gap-3">
                <p className="text-sm font-medium">{t("accounts.client")}</p>
                <div className="grid max-h-[40dvh] divide-y divide-slate-200 overflow-y-auto rounded-xl border border-slate-300 p-1">
                  {accounts.list.accounts.map(account => (
                    <AccountRow key={account.id} account={account} current={account.id === currentId && !account.expired}
                      busy={accounts.busy} choose={() => accounts.choose(account, signIn, async () => {
                        setError("");
                        setCurrentId(account.id);
                        setEmail(account.email);
                        try { await launch(target, false); }
                        catch { accounts.setError(t("accounts.denied")); }
                      })} />
                  ))}
                </div>
                <Button variant="outline" className="h-11" isDisabled={accounts.busy} onPress={() => signIn()}>
                  {t("accounts.other")}
                </Button>
              </div>
            ) : <form
              className="grid gap-3"
              onSubmit={(event) => {
                event.preventDefault();
                void submit();
              }}
            >
              {!identity && (
                <div
                  className="flex gap-1 rounded-lg bg-slate-100 p-1"
                  role="group"
                  aria-label={tr("登录方式", "Sign-in method")}
                >
                  {(["email", "password"] as const).map((item) => (
                    <button
                      key={item}
                      type="button"
                      disabled={busy}
                      aria-pressed={mode === item}
                      className={`h-9 flex-1 rounded-md px-3 text-sm transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring ${
                        mode === item
                          ? "bg-white font-medium text-slate-900 shadow-sm"
                          : "text-slate-600 hover:text-slate-900"
                      }`}
                      onClick={() => switchMode(item)}
                    >
                      {item === "email"
                        ? tr("邮箱验证码", "Email code")
                        : tr("密码", "Password")}
                    </button>
                  ))}
                </div>
              )}
              <label className="grid gap-1 text-sm font-medium text-slate-700">
                {tr("邮箱", "Email")}
                <Input
                  required
                  type="email"
                  autoComplete="email"
                  className="w-full border border-input focus:ring-inset"
                  value={email}
                  disabled={busy || !!identity}
                  onChange={(event) => setEmail(event.target.value)}
                />
              </label>
              {mode === "password" && (
                <PasswordField
                  label={tr("密码", "Password")}
                  value={password}
                  onChange={setPassword}
                  autoComplete="current-password"
                  disabled={busy}
                />
              )}
              {mode === "email" && identity && (
                <>
                  <label className="grid gap-1 text-sm font-medium text-slate-700">
                    {tr("邮箱验证码", "Email code")}
                    <Input
                      required
                      autoFocus
                      autoComplete="one-time-code"
                      inputMode="numeric"
                      className="w-full border border-input focus:ring-inset"
                      pattern="[0-9]{6}"
                      maxLength={6}
                      disabled={busy}
                      value={code}
                      onChange={(event) => setCode(event.target.value)}
                    />
                  </label>
                  <Button
                    type="button"
                    variant="ghost"
                    isDisabled={busy}
                    onPress={() => {
                      setIdentity(undefined);
                      setCode("");
                      setError("");
                    }}
                  >
                    {tr("修改邮箱或重新发送", "Change email or resend")}
                  </Button>
                </>
              )}
              {error && (
                <p role="alert" className="text-sm text-red-700">
                  {error}
                </p>
              )}
              {error && mailDown && mode === "email" && !identity && (
                <button
                  type="button"
                  disabled={busy}
                  className="justify-self-start text-sm text-accent hover:underline focus-visible:outline-offset-[-2px]"
                  onClick={() => switchMode("password")}
                >
                  {t("auth.emailCode.usePassword")}
                </button>
              )}
              <Button
                type="submit"
                variant={reject ? "danger" : "primary"}
                className="h-11"
                isDisabled={
                  busy ||
                  !address ||
                  (mode === "email" && !identity && seconds > 0) ||
                  (mode === "password" && !password)
                }
              >
                {busy ? <Loader2 className="size-4 animate-spin" aria-hidden /> : null}
                {submitLabel}
              </Button>
            </form>}
            {!target.password && (
                <button
                  type="button"
                  disabled={busy || accounts.busy}
                  className="justify-self-center text-xs text-slate-500 underline-offset-4 hover:text-slate-800 hover:underline disabled:opacity-50"
                  onClick={() => {
                    setReject(!reject);
                    setError("");
                  }}
                >
                  {reject
                    ? tr("返回登录", "Back to sign in")
                    : tr("不是我安装的？", "Didn't install this Client?")}
                </button>
              )}
          </>
        )}
      </section>
    </main>
  );
}
