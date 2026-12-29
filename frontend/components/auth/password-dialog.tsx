"use client";
import * as React from "react";
import { Alert, Button, Form, Modal } from "@heroui/react";
import { Check, Loader2, Mail } from "lucide-react";
import { useAuth } from "./auth-provider";
import { EmailCodeField, fallbackMask } from "./email-code-field";
import { PasswordField } from "./password-field";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { AuthError, requestEmailCode, updateLoginPassword } from "@/lib/auth";
import { loginErrorText, validLoginPassword } from "@/lib/password-auth";
import { passwordLimitText } from "@/lib/password-limit";

export function PasswordDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const { session, refresh } = useAuth();
  const { t } = useLocaleText();
  const state = session?.password;
  const email = session?.user?.email;
  const [password, setPassword] = React.useState("");
  const [confirm, setConfirm] = React.useState("");
  const [current, setCurrent] = React.useState("");
  const [code, setCode] = React.useState("");
  const [device, setDevice] = React.useState("");
  const [byCode, setByCode] = React.useState(false);
  const [expired, setExpired] = React.useState(false);
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState<"send" | "save" | null>(null);
  const [saved, setSaved] = React.useState(false);
  const pending = React.useRef<symbol | null>(null);
  const required = expired || state?.proofRequired !== false;
  const useCode = required && (byCode || !state?.hasPassword);
  const ready = !required || (useCode ? !!device && code.length === 6 : !!current);

  function clearFields() {
    setCurrent("");
    setCode("");
    setDevice("");
    setPassword("");
    setConfirm("");
  }

  React.useEffect(() => {
    pending.current = null;
    clearFields();
    setBusy(null);
    setByCode(false);
    setExpired(false);
    setError("");
    setSaved(false);
  }, [open, session?.user?.id]);

  async function submit(action: "send" | "save") {
    if (pending.current || !open || !state || !email || saved) return;
    if (action === "save") {
      if (!ready) return;
      if (!validLoginPassword(password)) return setError(t("auth.password.policy"));
      if (password !== confirm) return setError(t("auth.password.mismatch"));
    }
    const request = Symbol();
    pending.current = request;
    setBusy(action);
    setError("");
    try {
      if (action === "send") {
        const { identity } = await requestEmailCode(email);
        if (pending.current !== request) return;
        setDevice(identity.authDeviceId);
        setCode("");
        return;
      }
      const proof = !required ? undefined : useCode
        ? { emailCode: code, authDeviceId: device }
        : { currentPassword: current };
      await updateLoginPassword(password, state.version, proof);
      if (pending.current !== request) return;
      clearFields();
      setSaved(true);
      await refresh();
    } catch (err) {
      if (pending.current !== request) return;
      const reason = err instanceof AuthError ? err.code : undefined;
      if (action === "send" && reason !== "email_code_cooldown" && reason !== "email_code_rate_limited") {
        // A failed resend leaves the previous code and its original device intact.
        setError(t(device ? "auth.emailCode.resendFailed"
          : state.hasPassword ? "auth.password.sendFailed" : "auth.password.setupSendFailed"));
        return;
      }
      if (reason === "password_proof_required") {
        setExpired(true);
        return;
      }
      if (reason === "current_password_invalid") setCurrent("");
      if (action === "save" && reason?.startsWith("email_code_")) setCode("");
      if (reason === "password_changed") void refresh();
      const text = reason === "PASSWORD_RATE_LIMITED" ? passwordLimitText(err, t)
        : reason === "password_rate_limited" ? t("auth.password.updateRateLimited")
        : err instanceof AuthError ? loginErrorText(err, t) : undefined;
      setError(text ?? (err instanceof Error ? err.message : String(err)));
    } finally {
      if (pending.current === request) {
        pending.current = null;
        setBusy(null);
      }
    }
  }

  return (
    <Modal.Backdrop
      isOpen={open}
      onOpenChange={(next) => {
        if (!pending.current) onOpenChange(next);
      }}
    >
      <Modal.Container placement="center">
        <Modal.Dialog className="light !bg-white !text-slate-900">
          {!busy ? <Modal.CloseTrigger /> : null}
          <Modal.Header className="pr-10">
            <Modal.Heading>
              {t(saved ? "auth.password.saved"
                : state?.hasPassword ? "auth.password.changeTitle" : "auth.password.setTitle")}
            </Modal.Heading>
          </Modal.Header>
          <Form
            className="grid min-h-0 min-w-0 grid-rows-[minmax(0,1fr)_auto] gap-4 pt-4"
            onSubmit={(event) => {
              event.preventDefault();
              void submit("save");
            }}
          >
            <Modal.Body className="grid min-w-0 gap-4 !text-slate-900">
              {saved ? (
                <p className="flex items-center gap-2 text-sm text-emerald-700" role="status">
                  <Check className="h-4 w-4" />
                  {t("auth.password.savedHint")}
                </p>
              ) : (
                <>
                  {required ? (
                    <div className="grid min-w-0 gap-2">
                      <p className="text-sm text-slate-600" role={expired && !error ? "alert" : undefined}>
                        {t("auth.password.proof")}
                      </p>
                      {useCode ? (
                        <>
                          <p className="text-sm text-slate-600 [overflow-wrap:anywhere]" role="status">
                            {t(device ? "auth.verifySubtitle" : "auth.password.destination", {
                              destination: fallbackMask(email || ""),
                            })}
                          </p>
                          {device ? (
                            <EmailCodeField aria-label={t("auth.code")} value={code} onChange={setCode} isDisabled={!!busy} />
                          ) : null}
                          <Button
                            type="button"
                            variant="outline"
                            className="min-h-11 justify-self-start focus-visible:outline-offset-[-2px]"
                            isDisabled={!!busy || !email}
                            onClick={() => submit("send")}
                          >
                            {busy === "send" ? <Loader2 className="h-4 w-4 animate-spin" /> : <Mail className="h-4 w-4" />}
                            {t(device ? "auth.resend" : "auth.sendCode")}
                          </Button>
                        </>
                      ) : (
                        <PasswordField
                          label={t("auth.password.current")}
                          autoComplete="current-password"
                          value={current}
                          onChange={setCurrent}
                          autoFocus
                          disabled={!!busy}
                        />
                      )}
                      {state?.hasPassword ? (
                        <button
                          type="button"
                          disabled={!!busy}
                          className="justify-self-start text-sm text-accent hover:underline focus-visible:outline-offset-[-2px]"
                          onClick={() => {
                            setCurrent("");
                            setCode("");
                            setByCode(!byCode);
                            setError("");
                          }}
                        >
                          {t(useCode ? "auth.password.useCurrent" : "auth.password.changeByCode")}
                        </button>
                      ) : null}
                    </div>
                  ) : null}
                  <p className="text-sm text-slate-500">
                    {t(state?.hasPassword ? "auth.password.changeHint" : "auth.password.setupHint")}
                  </p>
                  <p className="text-sm text-slate-500">{t("auth.password.emailNotice")}</p>
                  <PasswordField
                    label={t("auth.password.new")}
                    value={password}
                    onChange={setPassword}
                    autoFocus={!required}
                    disabled={!!busy}
                  />
                  <PasswordField
                    label={t("auth.password.confirm")}
                    value={confirm}
                    onChange={setConfirm}
                    disabled={!!busy}
                  />
                  <p className="text-xs text-slate-500">{t("auth.password.policy")}</p>
                </>
              )}
              {error ? <Alert status="danger" role="alert">{error}</Alert> : null}
            </Modal.Body>
            <Modal.Footer>
              <Button
                type="button"
                variant="ghost"
                className="min-h-11"
                isDisabled={!!busy}
                onClick={() => onOpenChange(false)}
              >
                {t(saved ? "common.close" : state?.hasPassword ? "common.cancel" : "auth.password.later")}
              </Button>
              {!saved ? (
                <Button
                  type="submit"
                  variant="primary"
                  className="min-h-11"
                  isDisabled={!!busy || !state || !password || !confirm || !ready}
                >
                  {busy === "save" ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
                  {t("auth.password.save")}
                </Button>
              ) : null}
            </Modal.Footer>
          </Form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
