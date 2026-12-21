"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { Check, Copy, ExternalLink, LogIn, Mail } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useShareConnectionToken } from "@/lib/use-share-connection-token";
import { canConnectShare } from "@/lib/share-onboarding";
import { recordShareOnboarding } from "@/lib/api";
import { DASHBOARD_ACCOUNT_SECURITY_PATH } from "@/lib/dashboard-nav";
import { ShareSetupGuide } from "./share-setup-guide";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { ShareConnectionTestRow } from "@/components/dashboard/share-connection-test";
import {
  shareEnabledApps,
  SHARE_APP_LABELS,
} from "@/lib/share-app";
import type { ShareView } from "@/lib/types";

const ROUTER_OPEN_LOGIN_EVENT = "router-open-login";

/**
 * Dashboard Share「连接」弹窗。
 *
 * API Key 是当前登录用户的固定密钥（/v1/me/api-token），与是否为该 Share 的
 * owner / shareto 无关。连接测试与卡片入口共用 Share 使用权限。
 */
export const ShareConnectDialog = React.memo(function ShareConnectDialog({
  share,
  directApiUrl,
  autoImage,
  open,
  onOpenChange,
}: {
  share: ShareView | null;
  directApiUrl?: string;
  autoImage?: { provider: string; model: string };
  open: boolean;
  onOpenChange: (next: boolean) => void;
}) {
  const { t, locale } = useLocaleText();
  const { session, loading } = useAuth();
  const authenticated = !!session?.authenticated;
  const canConnect = authenticated && !!share && canConnectShare(share);
  const credentials = useShareConnectionToken(
    open && !loading && authenticated,
    session?.user?.id,
    session?.user?.email,
  );

  const baseUrl = React.useMemo(() => {
    if (directApiUrl) return directApiUrl;
    if (!share?.subdomain) return "";
    if (typeof window === "undefined") return "";
    const host = window.location.host;
    if (!host) return "";
    return `https://${share.subdomain}.${host}`;
  }, [share?.subdomain, directApiUrl]);

  const token = credentials.value?.token;
  const apiTokenPlain = credentials.value?.apiToken || "";
  const tokenBusy = credentials.loading || authenticated && !credentials.matchesActor;
  const tokenError = credentials.error ? t("dashboard.connectDialog.localTest.keyUnavailable") : "";

  const apiKeyDisplay = React.useMemo(() => {
    // 优先明文；缺明文（老库没补 plaintext 列）才回落到 prefix + 遮罩 + 提示。
    if (apiTokenPlain) return apiTokenPlain;
    if (token?.prefix) return `${token.prefix}${"•".repeat(16)}`;
    return "";
  }, [apiTokenPlain, token?.prefix]);
  const apiKeyIsPlaintext = !!apiTokenPlain;

  const requestLogin = React.useCallback(() => {
    if (typeof window === "undefined") return;
    window.dispatchEvent(new CustomEvent(ROUTER_OPEN_LOGIN_EVENT));
    onOpenChange(false);
  }, [onOpenChange]);

  const ownerEmail = share?.ownerEmail?.trim() || "";
  const requestAccessHref = React.useMemo(() => {
    if (!ownerEmail) return null;
    const subject = encodeURIComponent(`Request access: ${share?.subdomain || share?.shareId || ""}`);
    return `mailto:${ownerEmail}?subject=${subject}`;
  }, [ownerEmail, share?.subdomain, share?.shareId]);

  const shareApps = shareEnabledApps(share);
  const target = autoImage && share?.bindings?.codex === autoImage.provider
    && share.appProviders?.codex?.some(p => p.id === autoImage.provider && p.enabled && p.codexImagePolicy?.chat === "auto")
    && share.appRuntimes?.codex?.modelProbe && shareApps.includes("codex") ? autoImage.model : undefined;
  const testApps = target
    ? [...shareApps].sort((a, b) => Number(b === "codex") - Number(a === "codex"))
    : shareApps;
  const shareAppLabel = shareApps.map((app) => SHARE_APP_LABELS[app]).join(" / ");

  useOnboarding(open && canConnect ? share?.shareId : undefined, credentials.actor, credentials.error);
  if (!share) return null;

  return (
    <Modal.Backdrop isOpen={open} onOpenChange={onOpenChange}>
        <Modal.Container placement="center">
          <Modal.Dialog className="light flex max-h-[min(90vh,calc(100vh-1.5rem))] w-[min(640px,calc(100vw-2rem))] max-w-none flex-col overflow-hidden !bg-white !text-slate-900 [--foreground:rgb(15,23,42)] [--muted:rgb(100,116,139)] [--overlay:#fff] [--overlay-foreground:rgb(15,23,42)] [--surface:#fff] [--surface-foreground:rgb(15,23,42)]">
            <Modal.CloseTrigger />
            <Modal.Header className="border-0 shadow-none">
              <div className="pr-8">
                <Modal.Heading>
                  {t("dashboard.connectDialog.title")}
                </Modal.Heading>
                <div className="mt-2 flex flex-wrap items-center gap-2 text-sm text-slate-600">
                  <span className="break-all font-medium text-slate-900">
                    {share.subdomain || share.shareName || share.shareId}
                  </span>
                  {shareApps.map((app) => (
                    <ShareAppLogo key={app} app={app} size={14} />
                  ))}
                </div>
                <p className="mt-1 text-xs text-slate-500">
                  {shareAppLabel
                    ? t("dashboard.connectDialog.appSharedSingle", { app: shareAppLabel })
                    : t("dashboard.connectDialog.appShared")}
                </p>
              </div>
            </Modal.Header>
            <Modal.Body className="grid min-h-0 flex-1 gap-5 overflow-y-auto !px-6 !py-5 !text-slate-900">
              <ConnectSection title={t("dashboard.connectDialog.credentials")}>
                {!share.isOnline && <p className="text-sm text-amber-800">{t("onboard.offline")}</p>}
                <BaseUrlRow t={t} baseUrl={baseUrl} shareId={share.shareId} />
                <ApiKeyRow key={credentials.actor} shareId={share.shareId}
                  t={t}
                  state={
                    loading || (authenticated && tokenBusy)
                      ? "loading"
                      : !authenticated
                        ? "unauth"
                        : tokenError
                          ? "error"
                          : "revealable"
                  }
                  apiKeyDisplay={apiKeyDisplay}
                  apiKeyIsPlaintext={apiKeyIsPlaintext}
                  tokenError={tokenError}
                  requestLogin={requestLogin}
                />
                {credentials.error ? (
                  <Button variant="ghost" size="sm" className="justify-self-start" onPress={credentials.retry}>
                    {t("common.retry")}
                  </Button>
                ) : null}
              </ConnectSection>
              {share.freeAccess && <p className="text-xs leading-5 text-slate-600">{locale.startsWith("zh") ? "使用前请查看公开规则。封禁永久有效，完整邮箱将公开，只有 Share 所有者可解除。" : "Review the public rules before use. Blocks are permanent and publish your full email until removed by the Share owner."}</p>}
              {canConnect && !autoImage && <ShareSetupGuide apps={shareApps} baseUrl={baseUrl} />}
              <ConnectSection title={t("dashboard.connectDialog.test.section")}>
                {canConnect && <p className="text-xs text-slate-600">{t("onboard.cost")}</p>}
                {canConnect && autoImage && !target && <p role="status" className="text-sm text-amber-800">{t("dashboard.images.stale")}</p>}
                {authenticated && !canConnect ? (
                  <p className="text-xs leading-5 text-slate-500">
                    {t("dashboard.connectDialog.test.needPermission")}
                    {requestAccessHref ? (
                      <>
                        {" · "}
                        <a
                          href={requestAccessHref}
                          className="inline-flex items-center gap-1 font-medium text-slate-700 underline-offset-4 hover:underline"
                        >
                          <Mail className="h-3 w-3" />
                          {t("dashboard.connectDialog.requestAccess")}
                        </a>
                      </>
                    ) : null}
                  </p>
                ) : null}
                <div className="divide-y divide-slate-100">
                  {testApps.map((app) => (
                    <ShareConnectionTestRow
                      key={`${target || ""}:${credentials.actor}:${token?.prefix || "no-key"}:${share.shareId}:${share.configRevision}:${app}:${share.bindings?.[app]}:${share.appRuntimes?.[app]?.modelProbe?.healthFingerprint || "no-probe"}`}
                      share={share}
                      autoImageModel={app === "codex" ? target : undefined}
                      app={app}
                      apiToken={apiTokenPlain}
                      baseUrl={baseUrl}
                      authenticated={authenticated}
                      canExecute={canConnect && credentials.matchesActor}
                      tokenLoading={tokenBusy}
                      tokenError={credentials.error}
                      isCurrentActor={credentials.isCurrent}
                      accountId={session?.user?.id || ""}
                    />
                  ))}
                </div>
              </ConnectSection>
              {canConnect && autoImage && <ShareSetupGuide apps={shareApps} baseUrl={baseUrl} />}
            </Modal.Body>
            <Modal.Footer className="sticky bottom-0 shrink-0 border-0 bg-white/95 backdrop-blur supports-[backdrop-filter]:bg-white/80">
              <Button
                variant="outline"
                onClick={() => onOpenChange(false)}
              >
                {t("dashboard.connectDialog.close")}
              </Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
    </Modal.Backdrop>
  );
});

function ConnectSection({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <section className="grid gap-3">
      <h3 className="text-[11px] font-semibold uppercase tracking-[0.08em] text-slate-500">{title}</h3>
      {children}
    </section>
  );
}

function useOnboarding(shareId: string | undefined, actor: string, error?: boolean) {
  React.useEffect(() => {
    if (shareId) recordShareOnboarding(shareId, "opened");
  }, [shareId, actor]);
  React.useEffect(() => {
    if (shareId && error) recordShareOnboarding(shareId, "load_failed");
  }, [shareId, actor, error]);
}

function BaseUrlRow({
  shareId,
  t,
  baseUrl,
}: {
  t: ReturnType<typeof useLocaleText>["t"];
  baseUrl: string;
  shareId: string;
}) {
  return (
    <div className="grid gap-1">
      <span className="text-xs font-medium uppercase tracking-wide text-slate-500">
        {t("dashboard.connectDialog.baseUrl")}
      </span>
      <div className="flex items-start gap-2 rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-slate-900">
        <div className="min-w-0 flex-1 break-all font-mono text-xs leading-5">
          {baseUrl || "-"}
        </div>
        <CopyButton value={baseUrl} t={t} onCopied={() => recordShareOnboarding(shareId, "address_copied")} />
      </div>
    </div>
  );
}

type ApiKeyState =
  | "loading"
  | "unauth"
  | "revealable"
  | "error";

function ApiKeyRow({
  shareId,
  t,
  state,
  apiKeyDisplay,
  apiKeyIsPlaintext,
  tokenError,
  requestLogin,
}: {
  t: ReturnType<typeof useLocaleText>["t"];
  shareId: string;
  state: ApiKeyState;
  apiKeyDisplay: string;
  apiKeyIsPlaintext: boolean;
  tokenError: string;
  requestLogin: () => void;
}) {
  const [shown, setShown] = React.useState(false);
  return (
    <div className="grid gap-1">
      <span className="text-xs font-medium uppercase tracking-wide text-slate-500">
        {t("dashboard.connectDialog.apiKey")}
      </span>
      {state === "loading" ? (
        <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-500">
          ···
        </div>
      ) : state === "unauth" ? (
        <div className="grid gap-2 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900">
          <span>{t("dashboard.connectDialog.loginRequired")}</span>
          <div>
            <Button variant="primary" onClick={requestLogin}>
              <LogIn className="h-4 w-4" />
              {t("dashboard.connectDialog.loginAction")}
            </Button>
          </div>
        </div>
      ) : state === "error" ? (
        <div className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-sm text-red-700">
          {tokenError || "error"}
        </div>
      ) : (
        // revealable
        <div className="grid gap-2">
          <div className="flex flex-wrap items-center gap-2 rounded-lg border border-slate-300 bg-white px-3 py-2 text-slate-900">
            <div className="min-w-0 flex-1 basis-24 break-all font-mono text-xs">
              {apiKeyIsPlaintext && !shown ? "••••••••••••••••" : apiKeyDisplay || "-"}
            </div>
            {apiKeyIsPlaintext && <Button variant="ghost" size="sm" aria-pressed={shown} onPress={() => setShown(!shown)}>{t(shown ? "onboard.hide" : "onboard.reveal")}</Button>}
            <CopyButton value={apiKeyIsPlaintext ? apiKeyDisplay : ""} t={t} onCopied={() => recordShareOnboarding(shareId, "key_copied")} />
          </div>
          <p className="text-xs text-slate-600">{t("onboard.key")}</p>
          {apiKeyIsPlaintext ? null : (
            <a href={DASHBOARD_ACCOUNT_SECURITY_PATH} className="inline-flex items-center gap-1 text-xs text-primary underline">
              <ExternalLink className="h-3 w-3" />
              {t("dashboard.connectDialog.maskedHint")}
            </a>
          )}
        </div>
      )}
    </div>
  );
}

function CopyButton({
  onCopied,
  value,
  t,
}: {
  onCopied: () => void;
  value: string;
  t: ReturnType<typeof useLocaleText>["t"];
}) {
  const [failed, setFailed] = React.useState(false);
  const [copied, setCopied] = React.useState(false);
  const copy = React.useCallback(
    async (event: React.MouseEvent<HTMLButtonElement>) => {
      // 全部局部副作用：clipboard 写入 + 本地 setState。不再走 heroui 全局
      // Toast.Provider —— 它依赖 react-aria 的 overlay/inert 机制，新 toast
      // 进出会触发整页 aria-hidden 重算，UI 看起来像"整屏刷新"。
      event.preventDefault();
      event.stopPropagation();
      if (!value) return;
      setCopied(false);
      try {
        await navigator.clipboard.writeText(value);
        setFailed(false);
        onCopied();
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      } catch {
        setFailed(true);
      }
    },
    [value, onCopied],
  );
  return (
    <span className="relative inline-flex shrink-0">
      <button
        type="button"
        onClick={copy}
        disabled={!value}
        title={copied ? t("dashboard.connectDialog.copyOk") : t("dashboard.connectDialog.copy")}
        aria-label={copied ? t("dashboard.connectDialog.copyOk") : t("dashboard.connectDialog.copy")}
        className="inline-flex size-9 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-100 hover:text-slate-900 focus-visible:ring-2 focus-visible:ring-inset disabled:cursor-not-allowed disabled:opacity-40"
      >
        <Copy className="h-4 w-4" />
      </button>
      {failed && <span role="alert" className="absolute right-0 top-full z-10 w-44 rounded-lg bg-amber-50 p-2 text-xs text-amber-900">{t("onboard.copyFailed")}</span>}
      {copied ? (
        <span
          role="status"
          aria-live="polite"
          // 局部"已复制"小条：绝对定位、淡入、定时移除。完全不依赖全局
          // Toast.Provider，所以不触发 react-aria 的整页 inert 重算。
          className="pointer-events-none absolute -top-7 right-0 inline-flex animate-fade-in-up items-center gap-1 rounded-md bg-emerald-600 px-2 py-0.5 text-[11px] font-medium text-white shadow-sm"
        >
          <Check className="h-3 w-3" />
          {t("dashboard.connectDialog.copyOk")}
        </span>
      ) : null}
    </span>
  );
}

export { ROUTER_OPEN_LOGIN_EVENT };

/**
 * Base URL and API Key for one Share, without the dialog chrome. Used right
 * after renting a seat so the buyer can start immediately.
 */
export function ShareConnectCredentials({ subdomain, shareId, apps = [] }: { subdomain: string; shareId: string; apps?: string[] }) {
  const { t } = useLocaleText();
  const { session, loading } = useAuth();
  const authenticated = !!session?.authenticated;
  const credentials = useShareConnectionToken(!loading && authenticated, session?.user?.id, session?.user?.email);
  useOnboarding(authenticated ? shareId : undefined, credentials.actor, credentials.error);
  const baseUrl = typeof window !== "undefined" && subdomain ? `https://${subdomain}.${window.location.host}` : "";
  const token = credentials.value?.token;
  const apiTokenPlain = credentials.value?.apiToken || "";
  const tokenBusy = credentials.loading || (authenticated && !credentials.matchesActor);
  const tokenError = credentials.error ? t("dashboard.connectDialog.localTest.keyUnavailable") : "";
  const apiKeyDisplay = apiTokenPlain || (token?.prefix ? `${token.prefix}${"•".repeat(16)}` : "");
  const requestLogin = () => window.dispatchEvent(new CustomEvent(ROUTER_OPEN_LOGIN_EVENT));
  return (
    <div className="grid gap-3">
      <BaseUrlRow t={t} baseUrl={baseUrl} shareId={shareId} />
      <ApiKeyRow key={credentials.actor} shareId={shareId}
        t={t}
        state={loading || (authenticated && tokenBusy) ? "loading" : !authenticated ? "unauth" : tokenError ? "error" : "revealable"}
        apiKeyDisplay={apiKeyDisplay}
        apiKeyIsPlaintext={!!apiTokenPlain}
        tokenError={tokenError}
        requestLogin={requestLogin}
      />
      <ShareSetupGuide apps={apps} baseUrl={baseUrl} />
      {credentials.error ? (
        <Button variant="ghost" size="sm" className="justify-self-start" onPress={credentials.retry}>{t("common.retry")}</Button>
      ) : null}
    </div>
  );
}
