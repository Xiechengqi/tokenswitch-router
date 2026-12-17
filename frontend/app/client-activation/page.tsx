"use client";

import { useEffect, useState } from "react";
import { Button, Input } from "@heroui/react";
import { ShieldCheck } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  authFetch,
  requestEmailCode,
  verifyEmailCode,
  type AuthDeviceIdentity,
} from "@/lib/auth";

export default function ClientActivation() {
  const { locale } = useLocaleText();
  const tr = (zh: string, en: string) => (locale === "zh-CN" ? zh : en);
  const [target, setTarget] = useState<{
    installationId: string;
    subdomain: string;
    password: boolean;
  }>();
  const [invalid, setInvalid] = useState(false);
  const [email, setEmail] = useState("");
  const [identity, setIdentity] = useState<AuthDeviceIdentity>();
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [seconds, setSeconds] = useState(0);
  const [error, setError] = useState("");
  const [rejected, setRejected] = useState(false);
  const [reject, setReject] = useState(false);
  useEffect(() => {
    const q = new URLSearchParams(location.search);
    const installationId = q.get("id"),
      subdomain = q.get("client");
    if (
      window.top === window &&
      installationId &&
      subdomain &&
      /^[a-z0-9-]{1,63}$/.test(subdomain)
    ) {
      setReject(q.get("reject") === "1" && q.get("password") !== "1");
      setTarget({
        installationId,
        subdomain,
        password: q.get("password") === "1",
      });
    } else {
      setInvalid(true);
    }
  }, []);
  useEffect(() => {
    if (!seconds) return;
    const timer = setTimeout(() => setSeconds(seconds - 1), 1000);
    return () => clearTimeout(timer);
  }, [seconds]);
  const address = email.trim().toLowerCase();
  async function submit() {
    if (!target || busy) return;
    setBusy(true);
    setError("");
    try {
      if (!identity) {
        const result = await requestEmailCode(address);
        setIdentity(result.identity);
        setSeconds(60);
        return;
      }
      await verifyEmailCode(address, code, identity);
      const { installationId, subdomain, password } = target;
      const post = async (path: string, body: object) => {
        const response = await authFetch(path, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        });
        if (!response.ok) throw new Error("denied");
        return response.json();
      };
      const result = await post("/v1/auth/client-activation", {
        installationId,
        subdomain,
        reject,
      });
      if (reject) {
        setRejected(true);
        return;
      }
      const nonce = crypto.randomUUID();
      const grant = await post("/v1/auth/client-web-tickets", {
        installationId,
        nonce,
        kind: "console",
      });
      if (
        !grant.ticket ||
        grant.origin !== result.origin ||
        grant.origin !==
          location.protocol + "//" + subdomain + "." + location.host
      )
        throw new Error("target changed");
      // A top-level form keeps the single-use credential out of URLs and history.
      const form = document.createElement("form");
      form.method = "post";
      form.action = grant.origin + "/web-api/auth/router-launch";
      for (const [name, value] of Object.entries({
        ticket: String(grant.ticket),
        nonce,
        prompt: result.first ? "first" : password ? "password" : "none",
      })) {
        const field = document.createElement("input");
        field.type = "hidden";
        field.name = name;
        field.value = value;
        form.append(field);
      }
      document.body.append(form);
      form.submit();
      form.remove();
    } catch {
      setError(
        tr(
          "请检查归属邮箱、验证码和设备地址，或稍后重新发送验证码。",
          "Check the owner email, code and Client address, or request another code.",
        ),
      );
      setCode("");
    } finally {
      setBusy(false);
    }
  }
  const title = target?.password
    ? tr("验证邮箱以管理密码", "Verify email to manage password")
    : tr("确认 Client 归属", "Confirm Client ownership");
  return (
    <main className="grid min-h-dvh place-items-center bg-slate-50 p-4">
      <section className="w-full max-w-md space-y-5 rounded-2xl border border-slate-300 bg-white p-6 shadow-sm">
        <div className="flex items-center gap-2 font-semibold text-slate-700">
          <ShieldCheck className="size-5 text-blue-700" />
          TokenSwitch Router
        </div>
        <h1 className="text-xl font-semibold">
          {rejected
            ? tr("已拒绝认领，隧道已关闭", "Claim declined and tunnel disabled")
            : reject
              ? tr("拒绝认领 Client", "Decline Client installation")
              : title}
        </h1>
        {invalid && (
          <p role="alert" className="text-sm text-red-700">
            {tr(
              "链接无效。请在新窗口打开安装摘要中的 Client 地址。",
              "Invalid link. Open the Client URL from the installation summary in a new window.",
            )}
          </p>
        )}
        {target && !rejected && (
          <>
            <p className="break-all rounded-lg bg-slate-100 p-3 font-mono text-sm">
              {target.subdomain}.{location.host}
            </p>
            <p className="text-sm leading-6 text-slate-700">
              {tr(
                "只认领您控制或信任的服务器。主机管理员可能读取存入的供应商凭证。请在当前 Router 页面完成邮箱验证。",
                "Only claim a server you trust. Its administrator may read provider credentials. Verify your email here on the Router.",
              )}
            </p>
            <form
              className="grid gap-3"
              onSubmit={(e) => {
                e.preventDefault();
                void submit();
              }}
            >
              <label className="grid gap-1 text-sm">
                {tr("安装时填写的邮箱", "Owner email")}
                <Input
                  required
                  type="email"
                  autoComplete="email"
                  className="w-full border border-input focus:ring-inset"
                  value={email}
                  disabled={busy || !!identity}
                  onChange={(e) => setEmail(e.target.value)}
                />
              </label>
              {identity && (
                <>
                  <label className="grid gap-1 text-sm">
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
                      onChange={(e) => setCode(e.target.value)}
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
              <Button
                type="submit"
                variant={reject ? "danger" : "primary"}
                isDisabled={busy || (!identity && seconds > 0)}
              >
                {!identity
                  ? seconds
                    ? seconds + "s"
                    : tr("发送验证码", "Send code")
                  : reject
                    ? tr("确认拒绝并关闭隧道", "Decline and disable tunnel")
                    : target.password
                      ? tr("验证并返回 Client", "Verify and return")
                      : tr("确认认领并登录", "Confirm and sign in")}
              </Button>
              {!target.password && (
                <Button
                  type="button"
                  variant="ghost"
                  isDisabled={busy}
                  onPress={() => setReject(!reject)}
                >
                  {reject
                    ? tr("返回认领", "Back to claim")
                    : tr(
                        "非本人安装，拒绝认领",
                        "I did not install this Client",
                      )}
                </Button>
              )}
            </form>
          </>
        )}
      </section>
    </main>
  );
}
