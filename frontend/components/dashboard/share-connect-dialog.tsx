"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { ArrowRight, Check, ChevronDown, Copy, ExternalLink, ImageIcon, LogIn, Mail, Plug } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useShareConnectionToken } from "@/lib/use-share-connection-token";
import { canConnectShare, resolveImageTest } from "@/lib/share-onboarding";
import { shareImageApi } from "@/lib/share-image-api";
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
  autoImage?: import("@/lib/share-onboarding").ImageTestIntent;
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
  const target = shareApps.includes("codex") ? resolveImageTest(share ?? undefined, autoImage) : undefined;
  const testApps = target
    ? [...shareApps].sort((a, b) => Number(b === "codex") - Number(a === "codex"))
    : shareApps;
  const shareAppLabel = shareApps.map((app) => SHARE_APP_LABELS[app]).join(" / ");

  const [tab, setTab] = React.useState<ConnectTab>(autoImage ? "test" : "setup");
  // An image hand-off lands on the test it preselected; every other open starts at setup.
  React.useEffect(() => {
    if (open) setTab(autoImage ? "test" : "setup");
  }, [open, share?.shareId, autoImage]);

  useOnboarding(open && canConnect ? share?.shareId : undefined, credentials.actor, credentials.error);
  if (!share) return null;

  const displayName = share.shareName || share.subdomain || share.shareId;
  const tabs: { id: ConnectTab; label: string }[] = [
    { id: "setup", label: t("dashboard.connectDialog.tabSetup") },
    { id: "test", label: t("dashboard.connectDialog.tabTest") },
  ];

  return (
    <Modal.Backdrop isOpen={open} onOpenChange={onOpenChange}>
        <Modal.Container placement="center">
          <Modal.Dialog className="light flex max-h-[min(90vh,calc(100vh-1.5rem))] w-[min(640px,calc(100vw-2rem))] max-w-none flex-col overflow-hidden !bg-white !p-0 !text-slate-900 [--foreground:rgb(15,23,42)] [--muted:rgb(100,116,139)] [--overlay:#fff] [--overlay-foreground:rgb(15,23,42)] [--surface:#fff] [--surface-foreground:rgb(15,23,42)]">
            <Modal.CloseTrigger />
            <Modal.Header className="shrink-0 border-0 !px-6 !pb-0 !pt-5 shadow-none">
              <div className="flex min-w-0 items-start gap-3 pr-10">
                <span aria-hidden="true" className="grid size-10 shrink-0 place-items-center rounded-xl border border-slate-300 bg-slate-50 text-slate-700">
                  <Plug className="size-5" />
                </span>
                <div className="min-w-0 flex-1">
                  <Modal.Heading className="truncate text-base font-semibold leading-6 text-slate-900">
                    {displayName}
                  </Modal.Heading>
                  <div className="mt-0.5 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500">
                    <span className="inline-flex items-center gap-1.5">
                      <span aria-hidden="true" className={`size-1.5 rounded-full ${share.isOnline ? "bg-emerald-500" : "bg-slate-400"}`} />
                      {t(share.isOnline ? "shareMarket.online" : "shareMarket.offline")}
                    </span>
                    {share.subdomain && share.subdomain !== displayName ? (
                      <span className="min-w-0 break-all font-mono text-slate-600">{share.subdomain}</span>
                    ) : null}
                    {shareApps.length ? (
                      <span className="inline-flex items-center gap-1" aria-label={shareAppLabel}>
                        {shareApps.map((app) => (
                          <ShareAppLogo key={app} app={app} size={14} />
                        ))}
                      </span>
                    ) : null}
                  </div>
                </div>
              </div>
            </Modal.Header>
            <div role="tablist" aria-label={t("dashboard.connectDialog.title")} className="flex shrink-0 gap-5 border-b border-slate-200 px-6 pt-3">
              {tabs.map((item) => (
                <button
                  key={item.id}
                  id={`share-connect-tab-${item.id}`}
                  type="button"
                  role="tab"
                  aria-selected={tab === item.id}
                  aria-controls={`share-connect-panel-${item.id}`}
                  tabIndex={tab === item.id ? 0 : -1}
                  onClick={() => setTab(item.id)}
                  onKeyDown={(event) => {
                    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                    event.preventDefault();
                    const next = tabs[(tabs.findIndex((row) => row.id === item.id) + 1) % tabs.length].id;
                    setTab(next);
                    document.getElementById(`share-connect-tab-${next}`)?.focus();
                  }}
                  className={`relative inline-flex h-10 items-center px-0.5 text-sm transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring ${
                    tab === item.id
                      ? "font-semibold text-slate-900"
                      : "font-medium text-slate-500 hover:text-slate-800"
                  }`}
                >
                  {item.label}
                  <span aria-hidden="true" className={`absolute inset-x-0 -bottom-px h-0.5 rounded-full ${tab === item.id ? "bg-slate-900" : "bg-transparent"}`} />
                </button>
              ))}
            </div>
            <Modal.Body className="min-h-0 flex-1 overflow-y-auto !px-6 !py-5 !text-slate-900">
              <div
                id="share-connect-panel-setup"
                role="tabpanel"
                aria-labelledby="share-connect-tab-setup"
                hidden={tab !== "setup"}
                className="grid gap-5"
              >
                {!share.isOnline && (
                  <p role="note" className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-900">
                    {t("onboard.offline")}
                  </p>
                )}
                <div className="grid gap-4">
                  <BaseUrlRow t={t} baseUrl={baseUrl} shareId={share.shareId}
                    hint={shareAppLabel
                      ? t("dashboard.connectDialog.appSharedSingle", { app: shareAppLabel })
                      : t("dashboard.connectDialog.appShared")} />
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
                </div>
                {share.freeAccess && (
                  <p role="note" className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-900">
                    {locale.startsWith("zh") ? "使用前请查看公开规则。封禁永久有效，完整邮箱将公开，只有 Share 所有者可解除。" : "Review the public rules before use. Blocks are permanent and publish your full email until removed by the Share owner."}
                  </p>
                )}
                {canConnect && (
                  <>
                    <ShareImageApiGuide key={share.shareId} share={share} baseUrl={baseUrl} email={session?.user?.email ?? ""} />
                    <ShareSetupGuide apps={shareApps} baseUrl={baseUrl} />
                  </>
                )}
              </div>
              <div
                id="share-connect-panel-test"
                role="tabpanel"
                aria-labelledby="share-connect-tab-test"
                hidden={tab !== "test"}
                className="grid gap-3"
              >
                {canConnect && <p className="text-xs leading-5 text-slate-500">{t("onboard.cost")}</p>}
                {canConnect && autoImage && !target && (
                  <p role="status" className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-900">
                    {t("dashboard.images.stale")}
                  </p>
                )}
                {authenticated && !canConnect ? (
                  <p className="rounded-lg border border-slate-300 bg-slate-50 px-3 py-2 text-xs leading-5 text-slate-600">
                    {t("dashboard.connectDialog.test.needPermission")}
                    {requestAccessHref ? (
                      <>
                        {" · "}
                        <a
                          href={requestAccessHref}
                          className="inline-flex items-center gap-1 font-medium text-slate-800 underline-offset-4 hover:underline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring"
                        >
                          <Mail className="h-3 w-3" />
                          {t("dashboard.connectDialog.requestAccess")}
                        </a>
                      </>
                    ) : null}
                  </p>
                ) : null}
                <div className="grid gap-2">
                  {testApps.map((app) => (
                    <div key={app} className="min-w-0 rounded-lg border border-slate-300 bg-white px-3">
                      <ShareConnectionTestRow
                        key={`${JSON.stringify(target)}:${credentials.actor}:${token?.prefix || "no-key"}:${share.shareId}:${share.configRevision}:${app}:${share.bindings?.[app]}:${share.appRuntimes?.[app]?.modelProbe?.healthFingerprint || "no-probe"}`}
                        share={share}
                        initialImage={app === "codex" ? target : undefined}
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
                    </div>
                  ))}
                </div>
              </div>
            </Modal.Body>
            <Modal.Footer className="shrink-0 gap-2 border-t border-slate-200 bg-white !px-6 !py-3">
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                {t("dashboard.connectDialog.close")}
              </Button>
              {tab === "setup" && canConnect ? (
                <Button variant="primary" onPress={() => setTab("test")}>
                  {t("dashboard.connectDialog.goTest")}
                  <ArrowRight className="h-4 w-4" aria-hidden="true" />
                </Button>
              ) : null}
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
    </Modal.Backdrop>
  );
});

type ConnectTab = "setup" | "test";

function useOnboarding(shareId: string | undefined, actor: string, error?: boolean) {
  React.useEffect(() => {
    if (shareId) recordShareOnboarding(shareId, "opened");
  }, [shareId, actor]);
  React.useEffect(() => {
    if (shareId && error) recordShareOnboarding(shareId, "load_failed");
  }, [shareId, actor, error]);
}

const FIELD_LABEL = "text-xs font-medium text-slate-600";
const FIELD_BOX = "flex min-h-10 items-center gap-1 rounded-lg border border-input bg-slate-50 py-1 pl-3 pr-1 text-slate-900";

function BaseUrlRow({
  shareId,
  t,
  baseUrl,
  hint,
}: {
  t: ReturnType<typeof useLocaleText>["t"];
  baseUrl: string;
  shareId: string;
  hint?: string;
}) {
  return (
    <div className="grid gap-1.5">
      <span className={FIELD_LABEL}>{t("dashboard.connectDialog.baseUrl")}</span>
      <div className={FIELD_BOX}>
        <div className="min-w-0 flex-1 break-all font-mono text-xs leading-5">
          {baseUrl || "-"}
        </div>
        <CopyButton value={baseUrl} t={t} onCopied={() => recordShareOnboarding(shareId, "address_copied")} />
      </div>
      {hint ? <p className="text-xs leading-5 text-slate-500">{hint}</p> : null}
    </div>
  );
}

function ShareImageApiGuide({ share, baseUrl, email }: { share: ShareView; baseUrl: string; email: string }) {
  const { t } = useLocaleText();
  const [expanded, setExpanded] = React.useState<string>();
  const api = shareImageApi(share, email, baseUrl);
  if (!api) return null;

  return (
    <section className="grid min-w-0 gap-2" aria-labelledby="share-images-api-title">
      <div className="flex flex-wrap items-center gap-2">
        <ImageIcon className="size-4 shrink-0 text-slate-500" aria-hidden="true" />
        <h3 id="share-images-api-title" className="text-sm font-semibold text-slate-900">{t("onboard.images.title")}</h3>
        {api.endpoints && (
          <span className="text-xs text-slate-600">
            {api.mode !== "legacy" && `${t(api.mode === "images" ? "dashboard.images.direct" : "dashboard.images.bridge")} · `}
            {api.model}
          </span>
        )}
      </div>
      {!api.endpoints ? (
        <p className="text-xs leading-5 text-slate-600">{t(api.mode === "disabled" ? "onboard.images.disabled" : "onboard.images.filtered")}</p>
      ) : (
        <>
          {api.endpoints.map(({ operation, url, curl }) => {
            const edit = operation === "image.edit";
            const label = t(edit ? "dashboard.connectDialog.test.operationImageEdit" : "dashboard.connectDialog.test.operationImageGeneration");
            const isOpen = expanded === operation;
            return (
              <div key={operation} className="grid min-w-0 gap-1">
                <div className="flex min-h-8 flex-wrap items-center gap-x-2">
                  <span className={FIELD_LABEL}>{label}</span>
                  <span className="font-mono text-xs font-medium text-slate-600">POST</span>
                  {curl ? (
                    <Button variant="ghost" size="sm" className="ml-auto gap-1 px-2 text-xs"
                      aria-label={`${label} · ${t("onboard.images.curl")}`} aria-expanded={isOpen}
                      onPress={() => setExpanded(isOpen ? undefined : operation)}>
                      {t("onboard.images.curl")}
                      <ChevronDown className={`size-3.5 ${isOpen ? "rotate-180" : ""}`} aria-hidden="true" />
                    </Button>
                  ) : (
                    <span className="ml-auto text-xs text-amber-800">{t("onboard.images.denied")}</span>
                  )}
                </div>
                <div className={FIELD_BOX}>
                  <code className="min-w-0 flex-1 text-xs leading-5 [overflow-wrap:anywhere]">{url}</code>
                  <CopyButton value={url} t={t} subject={`${label} URL`} />
                </div>
                {curl && isOpen && (
                  <>
                    <div className="flex min-w-0 items-start gap-1 rounded-lg border border-slate-300 bg-white py-1 pl-3 pr-1">
                      <pre className="min-w-0 flex-1 whitespace-pre-wrap py-1.5 font-mono text-xs leading-5 text-slate-800 [overflow-wrap:anywhere]">{curl}</pre>
                      <CopyButton value={curl} t={t} subject={`${label} cURL`} />
                    </div>
                    <p className="break-words text-xs leading-5 text-slate-600">
                      {edit && `${t("onboard.images.file")} `}{t("onboard.images.hint")}
                    </p>
                  </>
                )}
              </div>
            );
          })}
          {api.endpoints.some(endpoint => !endpoint.curl) && (
            <p className="text-xs leading-5 text-slate-600">{t("onboard.images.permission")}</p>
          )}
        </>
      )}
    </section>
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
    <div className="grid gap-1.5">
      <span className={FIELD_LABEL}>{t("dashboard.connectDialog.apiKey")}</span>
      {state === "loading" ? (
        <div className="flex min-h-10 items-center rounded-lg border border-input bg-slate-50 px-3 text-sm text-slate-500">
          ···
        </div>
      ) : state === "unauth" ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-200 bg-amber-50 py-2 pl-3 pr-2 text-sm text-amber-900">
          <span>{t("dashboard.connectDialog.loginRequired")}</span>
          <div>
            <Button variant="primary" size="sm" onClick={requestLogin}>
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
          <div className={`${FIELD_BOX} flex-wrap`}>
            <div className="min-w-0 flex-1 basis-24 break-all font-mono text-xs leading-5">
              {apiKeyIsPlaintext && !shown ? "••••••••••••••••" : apiKeyDisplay || "-"}
            </div>
            {apiKeyIsPlaintext && <Button variant="ghost" size="sm" aria-pressed={shown} onPress={() => setShown(!shown)}>{t(shown ? "onboard.hide" : "onboard.reveal")}</Button>}
            <CopyButton value={apiKeyIsPlaintext ? apiKeyDisplay : ""} t={t} onCopied={() => recordShareOnboarding(shareId, "key_copied")} />
          </div>
          <p className="text-xs leading-5 text-slate-500">{t("onboard.key")}</p>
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
  subject,
  value,
  t,
}: {
  onCopied?: () => void;
  subject?: string;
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
        onCopied?.();
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      } catch {
        setFailed(true);
      }
    },
    [value, onCopied],
  );
  const action = t(copied ? "dashboard.connectDialog.copyOk" : "dashboard.connectDialog.copy");
  const label = subject ? `${action} · ${subject}` : action;
  return (
    <span className="relative inline-flex shrink-0">
      <button
        type="button"
        onClick={copy}
        disabled={!value}
        title={label}
        aria-label={label}
        className="inline-flex size-8 items-center justify-center rounded-md text-slate-600 transition-colors hover:bg-slate-200 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-40"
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
