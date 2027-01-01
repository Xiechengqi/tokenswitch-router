"use client";

import { requestFilterSummary } from "@/lib/provider-request-filter";
import * as React from "react";
import { Button, Checkbox } from "@heroui/react";
import { Check, ChevronDown, Copy, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ZenObservations } from "./zen-observations";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { useDashboardData } from "@/components/dashboard/dashboard-data";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ResponsesProbe } from "./responses-probe";
import { codexAccessConfig } from "@/lib/agent-access";
import { ApiError, getZenTestProbes, recoverShareAccountRateLimit, refreshShareUsage, testShareConnection } from "@/lib/api";
import { ShareGatewayCooldown } from "./share-gateway-cooldown";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import { buildShareProbeCurl, codexImageTestModelLabel, zenTestChoices } from "@/lib/share-model-probe";
import { allowedChatImageModel, type resolveImageTest } from "@/lib/share-onboarding";
import { imageTestResult } from "@/lib/share-image-test";
import { loadZenCliCatalog, zenClaudeCodeCommand, zenCodexCliCommand, ZenCliCatalogError, type ZenCliApp, type ZenCliCatalog } from "@/lib/zen-cli";
import { openShareLocalTest, SHARE_LOCAL_TEST_ORIGIN, shareLocalTestUnavailable } from "@/lib/share-local-test";
import { forgetShareLocalTestConsent, hasShareLocalTestConsent, rememberShareLocalTestConsent } from "@/lib/share-local-test-consent";
import type {
  ShareConnectionTestResponse,
  ZenTestChoice,
  ShareUpstreamProvider,
  ShareView,
} from "@/lib/types";

type TFn = ReturnType<typeof useLocaleText>["t"];
type TestApp = "claude" | "codex" | "gemini";
type TestOperation = NonNullable<import("@/lib/types").ShareConnectionTestRequest["operation"]>;

function runtimeForApp(share: ShareView, app: TestApp) {
  return share.appRuntimes?.[app];
}

function ZenCliSetup({ app, allowWebSearch, baseUrl, apiToken, shareId, providerId, isCurrentActor, t }: {
  app: ZenCliApp;
  allowWebSearch?: boolean;
  baseUrl: string;
  apiToken: string;
  shareId: string;
  providerId: string;
  isCurrentActor: () => boolean;
  t: TFn;
}) {
  const [catalog, setCatalog] = React.useState<ZenCliCatalog>();
  const text = app === "claude" ? "dashboard.connectDialog.zenClaude" : "dashboard.connectDialog.zenCodex";
  const command = app === "claude" ? zenClaudeCodeCommand : zenCodexCliCommand;
  const [state, setState] = React.useState<"idle" | "loading" | "ready" | "error" | ZenCliCatalogError["reason"]>("idle");
  const [selectedId, setSelectedId] = React.useState("");
  const request = React.useRef<AbortController | undefined>(undefined);
  React.useEffect(() => () => request.current?.abort(), []);

  const load = async () => {
    if (!isCurrentActor() || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setState("loading");
    try {
      const result = await loadZenCliCatalog(app, baseUrl, window.location.host, apiToken, shareId, providerId, controller.signal);
      if (!controller.signal.aborted && isCurrentActor()) {
        setCatalog(result);
        setSelectedId(result.models[0]?.id ?? "");
        setState("ready");
      }
    } catch (error) {
      if (!controller.signal.aborted && isCurrentActor()) {
        setState(error instanceof ZenCliCatalogError ? error.reason : "error");
      }
    } finally {
      if (request.current === controller) request.current = undefined;
    }
  };

  const selected = state === "ready" ? catalog?.models.find(model => model.id === selectedId) : undefined;
  const catalogError = state === "stale" || state === "bindingChanged"
    ? t(`dashboard.connectDialog.zenCli.${state}`)
    : state === "error" || (state === "ready" && !selected && !catalog?.unavailable.length) ? t(`${text}.unavailable`) : "";
  return (
    <details className="group" onToggle={event => {
      if (event.currentTarget.open) {
        void load();
      } else {
        request.current?.abort();
        request.current = undefined;
        setState("idle");
      }
    }}>
      <summary className="cursor-pointer py-1 text-xs font-medium text-slate-700">
        {t(`${text}.title`)}
      </summary>
      <div className="grid gap-2 py-1 text-xs text-slate-600">
        {state === "loading" ? <p role="status">{t(`${text}.loading`)}</p> : null}
        {catalogError ? (
          <div className="flex items-center gap-2">
            <p role="status">{catalogError}</p>
            <Button size="sm" variant="ghost" onPress={() => void load()}>{t("common.retry")}</Button>
          </div>
        ) : null}
        {state === "ready" && catalog?.unavailable.length ? (
          <div className="grid max-h-32 gap-1 overflow-auto text-amber-900" role="status">
            {catalog.unavailable.map(row => (
              <p className="break-words" key={row.id}>
                <code>{row.id}</code> · {t(`dashboard.connectDialog.zenCli.${row.reason}`)}
              </p>
            ))}
          </div>
        ) : null}
        {selected && catalog ? (
          <>
            {catalog.fixed ? <p>{t("dashboard.connectDialog.test.policySingle", { model: selected.id })}</p> : (
              <CompactSelect
                value={selectedId}
                onChange={setSelectedId}
                ariaLabel={t(`${text}.model`)}
                options={catalog.models.map(model => ({ value: model.id, label: model.displayName }))}
              />
            )}
            {!catalog.fixed && <ZenObservations key={selected.id} app={app} model={selected.id}
              shareId={shareId} providerId={providerId} isCurrentActor={isCurrentActor} />}
            <p>{t("dashboard.connectDialog.zenCli.hint")}</p>
            {selected.effort == null && <p>{t("dashboard.connectDialog.zenCli.omit")}</p>}
            {selected.effort === "none" && <p>{t("dashboard.connectDialog.zenCli.none")}</p>}
            <div className="flex items-center justify-between gap-2">
              <span>{t(`${text}.start`)}</span>
              <InlineCopyButton t={t} value={command(baseUrl, selected, false, allowWebSearch)} />
            </div>
            <pre className="max-h-44 overflow-auto rounded bg-slate-50 p-2 text-[11px]">{command(baseUrl, selected, false, allowWebSearch)}</pre>
            <div className="flex items-center justify-between gap-2">
              <span>{t(`${text}.verify`)}</span>
              <InlineCopyButton t={t} value={command(baseUrl, selected, true, allowWebSearch)} />
            </div>
          </>
        ) : null}
      </div>
    </details>
  );
}

function modelPolicyDescription(runtime: ShareUpstreamProvider | undefined, t: TFn) {
  if (runtime?.modelPolicy?.mode === "single") {
    return t("dashboard.connectDialog.test.policySingle", {
      model: runtime.modelPolicy.upstreamModel,
    });
  }
  if (runtime?.modelPolicy?.mode === "passthrough") {
    return [t("dashboard.connectDialog.test.policyPassthrough", {
      provider: runtime.providerName || runtime.providerType || t("dashboard.connectDialog.test.providerUnknown"),
    }), requestFilterSummary(runtime.modelPolicy.requestFilter,t)].filter(Boolean).join(" · ");
  }
  return t("dashboard.connectDialog.test.policyUnknown");
}

function InlineCopyButton({ value, t }: { value: string; t: TFn }) {
  const [copied, setCopied] = React.useState(false);
  const copy = React.useCallback(
    async (event: React.MouseEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (!value) return;
      try {
        await navigator.clipboard.writeText(value);
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      } catch {
        // 静默失败
      }
    },
    [value],
  );
  return (
    <span className="relative inline-flex shrink-0">
      <button
        type="button"
        onClick={copy}
        disabled={!value}
        title={copied ? t("dashboard.connectDialog.copyOk") : t("dashboard.connectDialog.copy")}
        aria-label={copied ? t("dashboard.connectDialog.copyOk") : t("dashboard.connectDialog.copy")}
        className="inline-flex h-6 w-6 items-center justify-center rounded text-slate-400 hover:bg-slate-100 hover:text-slate-700 disabled:cursor-not-allowed disabled:opacity-40"
      >
        <Copy className="h-3.5 w-3.5" />
      </button>
      {copied ? (
        <span
          role="status"
          aria-live="polite"
          className="pointer-events-none absolute -top-6 right-0 inline-flex animate-fade-in-up items-center gap-1 rounded bg-emerald-600 px-1.5 py-0.5 text-[11px] font-medium text-white shadow-sm"
        >
          <Check className="h-2.5 w-2.5" />
          {t("dashboard.connectDialog.copyOk")}
        </span>
      ) : null}
    </span>
  );
}

type TestState = "idle" | "running" | "done" | "error";

export function ShareConnectionTests({ apps, actor, share, initialImage, responsesWebsocket, ...props }:
  Omit<React.ComponentProps<typeof ShareConnectionTestRow>, "app"> & { apps: TestApp[]; actor: string }) {
  return <div className="grid gap-2">
    {apps.map(app => (
      <div key={app} className="min-w-0 rounded-lg border border-slate-300 bg-white px-3">
        <ShareConnectionTestRow
          key={`${JSON.stringify(initialImage)}:${actor}:${props.apiToken.slice(0,14) || "no-key"}:${share.shareId}:${share.configRevision}:${app}:${share.bindings?.[app]}:${share.appRuntimes?.[app]?.modelProbe?.healthFingerprint || "no-probe"}`}
          {...props} app={app} share={share}
          initialImage={app === "codex" ? initialImage : undefined}
          responsesWebsocket={app === "codex" && responsesWebsocket}
        />
      </div>
    ))}
  </div>;
}

export function ShareConnectionTestRow({
  responsesWebsocket,
  allowWebSearch,
  initialImage,
  share,
  app,
  apiToken,
  baseUrl,
  authenticated,
  canExecute,
  tokenLoading,
  tokenError,
  isCurrentActor,
  accountId,
}: {
  share: ShareView;
  initialImage?: ReturnType<typeof resolveImageTest>;
  responsesWebsocket?: boolean;
  allowWebSearch?: boolean;
  app: TestApp;
  apiToken: string;
  baseUrl: string;
  authenticated: boolean;
  canExecute: boolean;
  tokenLoading: boolean;
  tokenError: boolean;
  isCurrentActor: () => boolean;
  accountId: string;
}) {
  const { locale, t } = useLocaleText();
  const { refresh: refreshDashboard, imageTests, rememberImageTest } = useDashboardData();
  const [testState, setTestState] = React.useState<TestState>("idle");
  const [result, setResult] = React.useState<ShareConnectionTestResponse | null>(null);
  const [errorMsg, setErrorMsg] = React.useState("");
  const [refreshState, setRefreshState] = React.useState<TestState>("idle");
  const [refreshMsg, setRefreshMsg] = React.useState("");
  const [operation, setOperation] = React.useState<TestOperation>(initialImage?.operation ?? "text");
  const [imageModel, setImageModel] = React.useState(initialImage?.model);
  const [protocol, setProtocol] = React.useState<import("@/lib/types").ImageChatProtocol>("chat");
  const [effort, setEffort] = React.useState("default");
  const modelListId = React.useId();
  const [recoveryState, setRecoveryState] = React.useState<TestState>("idle");
  const [recoveryMsg, setRecoveryMsg] = React.useState("");
  const [localConfirmation, setLocalConfirmation] = React.useState<string | null>(null);
  const [localOpenFailed, setLocalOpenFailed] = React.useState(false);
  const [rememberLocalTest, setRememberLocalTest] = React.useState(false);
  const [localTrusted, setLocalTrusted] = React.useState(false);

  React.useEffect(() => {
    setLocalTrusted(hasShareLocalTestConsent(accountId));
  }, [accountId]);

  const isBound = !!(share.bindings?.[app]);
  const runtime = runtimeForApp(share, app);
  const zenProvider = share.bindings?.[app];
  const manualZen = operation === "text" && runtime?.providerType === "opencode_zen"
    && runtime.modelPolicy?.mode === "passthrough" && !runtime.modelProbe
    && (app === "codex" || app === "claude") && authenticated && canExecute && !!zenProvider;
  const [choices, setChoices] = React.useState<ZenTestChoice[]>();
  const [choiceStatus, setChoiceStatus] = React.useState<number>();
  const [choiceId, setChoiceId] = React.useState("");
  const [loadingChoices, setLoadingChoices] = React.useState(false);
  const choiceRequest = React.useRef<AbortController | null>(null);
  React.useEffect(() => {
    if (!manualZen) {
      setChoices(undefined);
      setChoiceId("");
      setLoadingChoices(false);
    }
    return () => choiceRequest.current?.abort();
  }, [manualZen]);
  const choice = manualZen ? choices?.find(row => row.id === choiceId) : undefined;
  const probe = runtime?.modelProbe ?? choice?.probe;
  const chooseModel = (id: string) => {
    setChoiceId(id);
    setLocalConfirmation(null);
    setResult(null);
    setErrorMsg("");
    setTestState("idle");
  };
  const readChoices = async () => {
    if (!manualZen || !isCurrentActor() || loadingChoices || testState === "running") return;
    choiceRequest.current?.abort();
    const controller = new AbortController();
    choiceRequest.current = controller;
    setLoadingChoices(true);
    setChoiceStatus(undefined);
    chooseModel("");
    setChoices(undefined);
    try {
      const data = await getZenTestProbes(share.shareId, app, controller.signal);
      if (!controller.signal.aborted && isCurrentActor()) setChoices(zenTestChoices(data, zenProvider, app));
    } catch (error) {
      if (!controller.signal.aborted && isCurrentActor()) {
        if (error instanceof ApiError) setChoiceStatus(error.status);
        setChoices([]);
      }
    } finally {
      if (!controller.signal.aborted) setLoadingChoices(false);
    }
  };
  const bound = app === "codex" ? share.appProviders?.codex?.find(p => p.id === share.bindings?.codex && p.enabled) : undefined;
  const images = bound?.codexImagePolicy;
  const policies = [runtime?.modelPolicy, bound?.modelPolicy];
  const fixed = policies.find(p => p?.mode === "single")?.upstreamModel;
  const permitted = (id: string) => allowedChatImageModel(id, ...policies);
  const suggestions = images ? Array.from(new Set([
    probe?.wireModel,
    ...(bound?.models ?? []).map(m => m.actualModel),
    ...(runtime?.models ?? []).map(m => m.actualModel),
    ...policies.flatMap(policy => policy?.mode === "passthrough" && policy.requestFilter?.mode === "allowlist"
      ? policy.requestFilter.models : []),
  ].filter((id): id is string => !!id && permitted(id)))) : [];
  const isImageTest = operation.startsWith("codex_");
  const expectedProviderId = isImageTest ? share.bindings?.codex : undefined;
  const chatModel = operation === "codex_chat_auto" || operation === "codex_chat_image"
    ? fixed ?? imageModel ?? probe?.wireModel ?? "" : undefined;
  const chatProtocol = chatModel === undefined || protocol === "chat" ? undefined
    : protocol === "lite" && operation !== "codex_chat_auto" ? "responses" : protocol;
  const reasoningEffort = chatModel !== undefined && effort !== "default" ? effort : undefined;
  const protocols = [
    { value: "chat", label: "Chat Completions" },
    { value: "responses", label: "Responses" },
    ...(operation === "codex_chat_auto" ? [{ value: "lite", label: "Codex CLI · Responses Lite" }] : []),
  ];
  const protocolName = protocols.find(p => p.value === (chatProtocol ?? "chat"))?.label;
  const clearChatResult = () => {
    setImageConfirmation(undefined);
    setResult(null);
    setErrorMsg("");
    setTestState("idle");
  };
  const invalidChat = chatModel !== undefined && !permitted(chatModel);
  const imageTestModel = isImageTest && images
    ? codexImageTestModelLabel(operation, images, share.codexImageTestModel, probe, chatModel)
    : undefined;
  const [imageConfirmation, setImageConfirmation] = React.useState<string>();
  const codexConfig = app === "codex" && runtime?.providerType !== "opencode_zen" && isBound && canExecute && baseUrl
    ? codexAccessConfig(`${baseUrl}/v1`, responsesWebsocket, allowWebSearch) : undefined;
  const localInput = { app, operation, baseUrl, apiToken, probe, authenticated, canExecute, isBound, tokenLoading, tokenError };
  const localUnavailable = manualZen && app === "codex" && !choice
    ? "dashboard.connectDialog.zenTest.choose" : shareLocalTestUnavailable(localInput);
  const localIdentity = JSON.stringify([share.shareId, app, operation, baseUrl, probe?.requestedModel, probe?.healthFingerprint, share.bindings?.[app], images, chatModel, chatProtocol, reasoningEffort]);
  const localDialogOpen = localConfirmation === localIdentity && !localUnavailable && isCurrentActor();
  const launchLocalTest = (remember: boolean) => {
    if (localUnavailable || !isCurrentActor()) {
      setLocalConfirmation(null);
      return;
    }
    try {
      if (!openShareLocalTest(localInput, isCurrentActor)) {
        setLocalOpenFailed(true);
        return;
      }
      setLocalConfirmation(null);
      setLocalOpenFailed(false);
      if (remember && isCurrentActor()) {
        setLocalTrusted(rememberShareLocalTestConsent(accountId));
      }
    } catch {
      // Do not expose a browser exception that could contain the sensitive URL.
      setLocalOpenFailed(true);
    }
  };
  const confirmLocalTest = () => {
    if (localConfirmation !== localIdentity) {
      setLocalConfirmation(null);
      return;
    }
    launchLocalTest(rememberLocalTest);
  };
  // Keep the live credential out of the DOM, including collapsed details.
  const curlPreview = React.useMemo(
    () => (baseUrl && probe ? buildShareProbeCurl(baseUrl, probe, "") : ""),
    [baseUrl, probe],
  );
  const curlCmd = React.useMemo(
    () => (baseUrl && probe ? buildShareProbeCurl(baseUrl, probe, apiToken) : ""),
    [baseUrl, probe, apiToken],
  );

  const runTest = React.useCallback(async () => {
    if (
      !canExecute ||
      !isBound ||
      invalidChat || (operation === "text" && !probe) ||
      testState === "running"
    ) return;
    setTestState("running");
    setResult(null);
    setErrorMsg("");
    try {
      const response = await testShareConnection(share.shareId, {
        app,
        operation: choice ? "zen_text" : operation,
        zenProbeId: choice?.id,
        chatModel,
        chatProtocol,
        reasoningEffort,
        expectedProviderId,
        expectedImagePolicy: isImageTest ? images : undefined,
        imagePreview: isImageTest || undefined,
        timeoutMs: isImageTest ? 180000 : 30000,
      });
      if (!isCurrentActor()) return;
      const image = isImageTest && imageTestResult(share.shareId, response, Date.now());
      if (image) rememberImageTest(image);
      // The dialog reads from the same expiring entry as the request history.
      setResult({ ...response, imagePreview: undefined });
      setTestState(response.success ? "done" : "error");
      void refreshDashboard();
    } catch (err) {
      if (!isCurrentActor()) return;
      if (choice && err instanceof ApiError && [403, 409].includes(err.status)) {
        setChoiceId("");
        setChoiceStatus(err.status);
        setChoices([]);
      } else {
        setErrorMsg(err instanceof Error ? err.message : String(err));
      }
      setTestState("error");
    }
  }, [canExecute, isBound, probe, choice, testState, share.shareId, app, operation, chatModel, chatProtocol, reasoningEffort, invalidChat, images, expectedProviderId, isCurrentActor, refreshDashboard, isImageTest, rememberImageTest]);

  const runUsageRefresh = React.useCallback(async () => {
    if (!canExecute || !isBound || refreshState === "running") return;
    setRefreshState("running");
    setRefreshMsg("");
    try {
      const response = await refreshShareUsage(share.shareId, { app });
      const failed = response.refreshed.filter((item) => !item.refreshed);
      if (failed.length > 0) {
        setRefreshState("error");
        setRefreshMsg(
          failed
            .map((item) => `${item.app}: ${item.error || "failed"}`)
            .join("; "),
        );
      } else {
        setRefreshState("done");
        const labels = response.refreshed
          .map((item) => item.providerName || item.providerId || item.app)
          .join(", ");
        setRefreshMsg(labels || t("dashboard.connectDialog.test.refreshUsageDone"));
      }
    } catch (err) {
      setRefreshState("error");
      setRefreshMsg(err instanceof Error ? err.message : String(err));
    }
  }, [canExecute, isBound, refreshState, share.shareId, app, t]);

  const runRecovery = React.useCallback(async () => {
    if (!share.canManage || recoveryState === "running") return;
    setRecoveryState("running");
    setRecoveryMsg("");
    try {
      const recovery = await recoverShareAccountRateLimit(share.shareId, app);
      if (!isCurrentActor()) return;
      if (recovery.outcome === "recovered" || recovery.outcome === "not_blocked") {
        setRecoveryState("done");
        setRecoveryMsg(t("dashboard.connectDialog.test.recoveryDone"));
        if (operation.startsWith("codex_") || manualZen) { void refreshDashboard(); return; }
        const response = await testShareConnection(share.shareId, { app, operation, timeoutMs: 30000 });
        if (!isCurrentActor()) return;
        setResult(response);
        setTestState(response.success ? "done" : "error");
        void refreshDashboard();
      } else {
        setRecoveryState("error");
        setRecoveryMsg(recovery.outcome === "still_rate_limited"
          ? t("dashboard.connectDialog.test.recoveryStillLimited")
          : recovery.message);
      }
    } catch (err) {
      if (!isCurrentActor()) return;
      setRecoveryState("error");
      setRecoveryMsg(err instanceof Error ? err.message : String(err));
    }
  }, [app, operation, manualZen, recoveryState, share.canManage, share.shareId, t, isCurrentActor, refreshDashboard]);

  const imageTrigger = result?.response?.headers.find(([k]) => k === "x-tokenswitch-image-trigger")?.[1];
  const imageRequestId = result?.response?.headers.find(([k]) => k === "x-tokenswitch-request-id")?.[1];
  const thumbnail = imageTests.find(test => test.shareId === share.shareId && test.requestId === imageRequestId)?.thumbnail;
  const running = testState === "running";
  const refreshing = refreshState === "running";
  const canRefreshUsage = share.canManage;

  let disabledReason: string | null = null;
  if (!isBound) disabledReason = t("dashboard.connectDialog.test.notBound");
  else if (!manualZen && operation === "text" && !probe && (!images || images.api === "disabled")) disabledReason = t("dashboard.connectDialog.test.probeUnavailable");
  else if (!authenticated) disabledReason = t("dashboard.connectDialog.test.needAuth");
  else if (!canExecute) disabledReason = t("dashboard.connectDialog.test.needPermission");

  const statusColor = result?.response
    ? result.success
      ? "text-emerald-700"
      : result.response.statusCode < 500
        ? "text-amber-700"
        : "text-red-700"
    : "text-slate-500";

  if (!isBound) {
    return (
      <div className="flex items-center justify-between gap-3 py-2.5 text-sm">
        <span className="flex min-w-0 items-center gap-2">
          <ShareAppLogo app={app} size={14} />
          <span className="font-medium text-slate-700">{SHARE_APP_LABELS[app]}</span>
        </span>
        <span className="text-xs text-slate-400">{disabledReason}</span>
      </div>
    );
  }

  return (
    <div className="grid gap-2.5 py-3 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <ShareAppLogo app={app} size={14} />
          <span className="shrink-0 font-medium text-slate-900">{SHARE_APP_LABELS[app]}</span>
        </div>
        {disabledReason ? (
          <span className="text-xs text-slate-400">{disabledReason}</span>
        ) : (
          <div className="flex min-w-0 max-w-full flex-wrap items-center gap-1.5">
            {app === "codex" ? (
              <CompactSelect
                value={operation}
                onChange={(value) => {
                  setLocalConfirmation(null);
                  setImageConfirmation(undefined);
                  setResult(null);
                  setErrorMsg("");
                  setTestState("idle");
                  setOperation(value as TestOperation);
                }}
                disabled={running}
                ariaLabel={t("dashboard.connectDialog.test.operationText")}
                triggerClassName="h-8 min-h-8"
                options={[
                  { value: "text", label: t("dashboard.connectDialog.test.operationText") },
                  ...(images && images.api !== "disabled" ? [
                    { value: "codex_image_generation", label: t(images.api === "images" ? "dashboard.images.direct" : "dashboard.images.bridge") },
                    { value: "codex_image_edit", label: t("dashboard.images.edit") },
                  ] : []),
                  ...(images && images.chat !== "disabled" && probe ? [{ value: "codex_chat_image", label: t("dashboard.images.explicit") }] : []),
                  ...(images?.chat === "auto" && probe ? [{ value: "codex_chat_auto", label: t("dashboard.images.auto") }] : []),
                  ...(share.grokMediaPolicy?.imageGenerationEnabled ? [{ value: "image_generation", label: t("dashboard.connectDialog.test.operationImageGeneration") }] : []),
                  ...(share.grokMediaPolicy?.imageEditEnabled ? [{ value: "image_edit", label: t("dashboard.connectDialog.test.operationImageEdit") }] : []),
                  ...(share.grokMediaPolicy?.videoGenerationEnabled ? [{ value: "video_generation", label: t("dashboard.connectDialog.test.operationVideoGeneration") }] : []),
                ]}
              />
            ) : null}
            {canRefreshUsage ? (
              <Button
                size="sm"
                variant="ghost"
                isDisabled={refreshing}
                onClick={refreshing ? undefined : runUsageRefresh}
                aria-label={t("dashboard.connectDialog.test.refreshUsage")}
              >
                {refreshing ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                {t("dashboard.connectDialog.test.refreshUsageShort")}
              </Button>
            ) : null}
            <Button
              size="sm"
              variant="outline"
              isDisabled={running || invalidChat || (operation === "text" && !probe)}
              onClick={running ? undefined : isImageTest ? () => setImageConfirmation(localIdentity) : runTest}
            >
              {running ? (
                <>
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  {t("dashboard.connectDialog.test.running")}
                </>
              ) : (
                t("dashboard.connectDialog.test.button")
              )}
            </Button>
            <span className="inline-flex" title={localUnavailable ? t(localUnavailable) : t("dashboard.connectDialog.localTest.hint")}>
              <Button size="sm" variant="outline" isDisabled={!!localUnavailable}
                aria-label={`${t("dashboard.connectDialog.localTest.button")} · ${t("dashboard.connectDialog.localTest.hint")}`}
                onPress={() => {
                  if (localUnavailable || !isCurrentActor()) return;
                  setLocalOpenFailed(false);
                  if (hasShareLocalTestConsent(accountId)) {
                    setLocalTrusted(true);
                    launchLocalTest(false);
                    return;
                  }
                  setRememberLocalTest(false);
                  setLocalConfirmation(localIdentity);
                }}>
                {t("dashboard.connectDialog.localTest.button")}
                <ExternalLink className="size-3.5" aria-hidden="true" />
              </Button>
            </span>
          </div>
        )}
      </div>

      {manualZen && (
        <div className="grid min-w-0 gap-2 text-xs leading-5 text-slate-700">
          <p>{t("dashboard.connectDialog.zenTest.hint")}</p>
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            {!!choices?.length && (
              <CompactSelect
                value={choiceId}
                onChange={chooseModel}
                ariaLabel={t("dashboard.connectDialog.test.testModel")}
                disabled={running || loadingChoices}
                className="min-w-0 max-w-full"
                options={[
                  { value: "", label: t("dashboard.connectDialog.zenTest.choose") },
                  ...choices.map(row => ({ value: row.id, label: row.probe.requestedModel })),
                ]}
              />
            )}
            <Button size="sm" variant="outline" isDisabled={running || loadingChoices} onPress={() => void readChoices()}>
              {loadingChoices ? <Loader2 aria-hidden="true" className="size-3.5 animate-spin" /> : <RefreshCw aria-hidden="true" className="size-3.5" />}
              {t(choices ? "dashboard.connectDialog.zenHistory.refresh" : "dashboard.connectDialog.zenTest.load")}
            </Button>
          </div>
          {choices?.length === 0 && (
            <p role="status">
              {t(choiceStatus === 403 ? "dashboard.connectDialog.test.needPermission" : "dashboard.connectDialog.zenTest.unavailable")}
              {choiceStatus && " · HTTP " + choiceStatus}
            </p>
          )}
        </div>
      )}
      {runtime?.providerType === "opencode_zen" && (
        <p role="note" className="rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-xs leading-5 text-amber-900">
          {t("dashboard.connectDialog.zenCli.freeAccess")}{" "}
          <a href="https://opencode.ai/docs/console/harnesses/" target="_blank" rel="noopener noreferrer"
            className="font-medium underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {t("dashboard.connectDialog.zenCli.accessDocs")}
          </a>
        </p>
      )}
      {operation === "text" && (app === "codex" || app === "claude") && authenticated && canExecute && isBound &&
        runtime?.providerType === "opencode_zen" && runtime.modelPolicy?.mode === "single" && share.bindings?.[app] && (
          <ZenObservations key={JSON.stringify([accountId, share.shareId, share.configRevision, app, share.bindings[app], runtime.modelPolicy, probe?.healthFingerprint])}
            app={app} model={runtime.modelPolicy.upstreamModel.replace(/\([^()]+\)$/, "").trim()}
            shareId={share.shareId} providerId={share.bindings[app]} isCurrentActor={isCurrentActor} />
        )}
      {chatModel !== undefined && images && <div className="grid gap-1 text-xs text-slate-700">
        <div className="mb-1 grid gap-2 sm:grid-cols-2">
          <div className="grid min-w-0 gap-1">
            <span>{t("dashboard.images.protocol")}</span>
            <CompactSelect value={chatProtocol ?? "chat"} options={protocols} disabled={running}
              ariaLabel={t("dashboard.images.protocol")} triggerClassName="h-9 min-w-0"
              onChange={value => { setProtocol(value as typeof protocol); clearChatResult(); }} />
          </div>
          <div className="grid min-w-0 gap-1">
            <span>{t("dashboard.images.effort")}</span>
            <CompactSelect value={effort} disabled={running} ariaLabel={t("dashboard.images.effort")}
              triggerClassName="h-9 min-w-0"
              options={[{value: "default", label: t("dashboard.images.defaultEffort")},
                ...["low", "medium", "high", "xhigh", "max"].map(value => ({ value, label: value }))]}
              onChange={value => { setEffort(value); clearChatResult(); }} />
          </div>
        </div>
        <label htmlFor={modelListId + "-input"}>{t(fixed ? "dashboard.images.fixed" : "dashboard.images.model")}</label>
        <input id={modelListId + "-input"} value={chatModel} list={modelListId} readOnly={!!fixed} disabled={running} maxLength={128}
          aria-describedby={invalidChat ? modelListId + "-error" : undefined}
          aria-invalid={invalidChat} className="h-9 w-full min-w-0 rounded-lg border border-input bg-white px-3 text-sm text-slate-900 read-only:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onChange={event => {
            setImageModel(event.target.value);
            clearChatResult();
          }}/>
        <datalist id={modelListId}>{suggestions.map(model => <option value={model} key={model}/>)}</datalist>
        {invalidChat && <span id={modelListId + "-error"} role="alert" className="text-red-700">{t("dashboard.images.invalidModel")}</span>}
      </div>}
      {isImageTest && images && <p className="text-xs leading-5 text-slate-600">
        {imageTestModel && <><span className="break-all font-mono text-slate-900">{imageTestModel}</span>{" · "}</>}
        {t(operation === "codex_chat_auto" ? "dashboard.images.autoHint" : "dashboard.images.testHint")}
      </p>}
      <ConfirmAlertDialog open={imageConfirmation === localIdentity && isImageTest && isCurrentActor()}
        title={t("dashboard.images.confirm")} description={t("dashboard.images.charge")}
        extra={<div className="grid gap-2 text-xs text-slate-700">
          {imageTestModel && <p className="break-all font-mono">{imageTestModel}</p>}
          {chatModel && <p>HTTP · {protocolName} · {reasoningEffort ?? t("dashboard.images.defaultEffort")}</p>}
          {operation === "codex_chat_auto" && <p>{t("dashboard.images.bridgeCost", { model: images?.driver ?? "" })}</p>}
          <p>{t("dashboard.images.testPreviewHint")}</p>
        </div>}
        confirmLabel={t("dashboard.images.run")} cancelLabel={t("common.cancel")}
        onOpenChange={open => { if (!open) setImageConfirmation(undefined); }}
        onConfirm={() => {
          if (imageConfirmation !== localIdentity || !isImageTest || !isCurrentActor()) return;
          setImageConfirmation(undefined);
          void runTest();
        }} />
      <ConfirmAlertDialog
        open={localDialogOpen}
        title={t("dashboard.connectDialog.localTest.title")}
        description={t("dashboard.connectDialog.localTest.warning", { origin: SHARE_LOCAL_TEST_ORIGIN })}
        extra={<>
          <p className="break-all font-mono text-xs">{baseUrl} · {probe?.requestedModel}</p>
          <Checkbox isSelected={rememberLocalTest} onChange={setRememberLocalTest} className="mt-3 items-start">
            <Checkbox.Control className="mt-0.5 border border-slate-300 bg-white shadow-none">
              <Checkbox.Indicator />
            </Checkbox.Control>
            <Checkbox.Content className="text-sm text-slate-700">{t("dashboard.connectDialog.localTest.remember")}</Checkbox.Content>
          </Checkbox>
          {localOpenFailed ? <p role="alert" className="mt-2 text-xs text-danger">{t("dashboard.connectDialog.localTest.openFailed")}</p> : null}
        </>}
        confirmLabel={t("dashboard.connectDialog.localTest.confirm")}
        cancelLabel={t("common.cancel")}
        onOpenChange={open => { if (!open) setLocalConfirmation(null); }}
        onConfirm={confirmLocalTest}
      />

      {!localUnavailable ? (
        <p className="text-xs leading-5 text-slate-500">
          {t("dashboard.connectDialog.localTest.billingHint")}
          {localTrusted ? <>{" · "}<button type="button" className="underline underline-offset-2 hover:text-slate-900 focus-visible:outline-2 focus-visible:outline-ring"
            onClick={() => { forgetShareLocalTestConsent(accountId); setLocalTrusted(false); }}>
            {t("dashboard.connectDialog.localTest.resetConsent")}
          </button></> : null}
        </p>
      ) : null}
      {localOpenFailed && !localDialogOpen ? <p role="alert" className="text-xs text-danger">{t("dashboard.connectDialog.localTest.openFailed")}</p> : null}

      {authenticated && canExecute && <ShareGatewayCooldown items={share.gatewayCooldowns} app={app} locale={locale} t={t} />}
      {operation === "text" && probe ? (
        <p className="text-xs leading-5 text-slate-500">
          {modelPolicyDescription(runtime, t)}{" "}
          <span className="text-slate-400">·</span>{" "}
          {t("dashboard.connectDialog.test.testModel")}{" "}
          <code className="break-all font-mono text-slate-700">{probe.requestedModel}</code>
        </p>
      ) : null}

      {refreshMsg ? (
        <p
          className={`text-xs ${
            refreshState === "error" ? "text-red-700" : "text-emerald-700"
          }`}
        >
          {refreshState === "error"
            ? t("dashboard.connectDialog.test.refreshUsageError", { message: refreshMsg })
            : t("dashboard.connectDialog.test.refreshUsageOk", { target: refreshMsg })}
        </p>
      ) : null}

      {codexConfig ? (
        <details>
          <summary className="cursor-pointer py-1 text-xs font-medium text-slate-700 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
            {t("dashboard.connectDialog.zenCodex.title")}
          </summary>
          <p className="py-1 text-xs text-slate-600">{t("dashboard.connectDialog.codexConfigHint")}</p>
          <div className="flex items-center justify-between gap-2">
            <code className="text-xs">~/.codex/config.toml</code>
            <InlineCopyButton t={t} value={codexConfig} />
          </div>
          <pre className="overflow-x-auto rounded bg-slate-50 p-2 text-[11px]">{codexConfig}</pre>
          {responsesWebsocket && <ResponsesProbe baseUrl={baseUrl} model={probe?.wireModel || fixed} />}
        </details>
      ) : null}
      {(app === "claude" || app === "codex") && runtime?.providerType === "opencode_zen" && canExecute && apiToken && baseUrl && share.bindings?.[app] ? (
        <ZenCliSetup
          allowWebSearch={allowWebSearch}
          key={JSON.stringify([app, baseUrl, share.shareId, share.configRevision, share.bindings[app], accountId, runtime.modelPolicy, runtime.modelProbe?.healthFingerprint])}
          app={app}
          baseUrl={baseUrl}
          apiToken={apiToken}
          shareId={share.shareId}
          providerId={share.bindings[app]}
          isCurrentActor={isCurrentActor}
          t={t}
        />
      ) : null}

      {operation === "text" && curlCmd ? (
        <details className="group">
          <summary className="flex cursor-pointer list-none items-center gap-2 py-1 text-xs font-medium text-slate-600 marker:content-none [&::-webkit-details-marker]:hidden">
            <ChevronDown className="h-3.5 w-3.5 shrink-0 -rotate-90 text-slate-400 transition-transform group-open:rotate-0" />
            <span className="min-w-0 flex-1 font-mono">{t("dashboard.connectDialog.test.curlLabel")}</span>
            {apiToken && <span className="text-xs text-amber-800">{t("onboard.copyCurl")}</span>}
            {apiToken && <InlineCopyButton value={curlCmd} t={t} />}
          </summary>
          <pre className="overflow-x-auto whitespace-pre-wrap break-all py-1.5 font-mono text-[11px] leading-relaxed text-slate-800">
            {curlPreview}
          </pre>
        </details>
      ) : null}

      {testState === "error" && errorMsg ? (
        <p className="text-xs text-red-700">
          {t("dashboard.connectDialog.test.networkError", { message: errorMsg })}
        </p>
      ) : null}

      {result ? (
        <div className="grid gap-2">
          {/* Status and reason are shown together, never one instead of the other:
              the code says what the upstream decided and the message says why, and
              hiding the code behind the message is what made a 429 read as a
              truncated stream. */}
          {result.response ? (
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
              <span className={`font-semibold ${statusColor}`}>
                {t("gateway.limit.direct")} · {result.response.statusCode} {result.response.statusText}
              </span>
              <span className="text-slate-400">·</span>
              <span className="text-slate-500">
                {t("dashboard.connectDialog.test.durationMs", { ms: String(result.durationMs) })}
              </span>
              {result.success && result.terminalEvent === "response.incomplete" ? (
                <span className="text-emerald-700">
                  {t("dashboard.connectDialog.test.outputLimitReached")}
                </span>
              ) : null}
              {!result.success && result.terminalEvent ? (
                <>
                  <span className="text-slate-400">·</span>
                  <span className="text-slate-500">
                    {t("dashboard.connectDialog.test.terminalEvent", {
                      event: result.terminalEvent,
                    })}
                  </span>
                </>
              ) : null}
              {result.schedulingRecovery ? (
                <>
                  <span className="text-slate-400">·</span>
                  <span className="text-emerald-700">
                    {t("dashboard.connectDialog.test.schedulingRecovered")}
                  </span>
                </>
              ) : null}
            </div>
          ) : null}

          {isImageTest && <div className="flex flex-wrap items-center gap-3 text-xs text-slate-600">
            {thumbnail && <img className="size-28 rounded-lg border border-input object-contain" src={thumbnail} alt={t("dashboard.imageLog.preview")} />}
            <div className="grid min-w-0 flex-1 gap-1">
              {result.success && <span className="font-medium text-emerald-700">{t("dashboard.images.received")}</span>}
              {result.success && !thumbnail && <span>{t("dashboard.images.previewMissing")}</span>}
              {imageRequestId && <code className="break-all">{imageRequestId}</code>}
              {operation === "codex_chat_auto" && imageTrigger === "auto" && <span>{t("dashboard.images.injected")}</span>}
              {operation === "codex_chat_auto" && imageTrigger === "none" && <span>{t("dashboard.images.skipped")}</span>}
            </div>
          </div>}
          {result.error ? (
            <p role="alert" className="text-xs text-red-700">{result.error === "Image response interrupted"
              ? t("dashboard.images.interrupted")
              : result.error === "Chat did not return a final image" ? t("dashboard.images.noResult") : result.error}</p>
          ) : null}

          {result.failure?.code === "tokenswitch_rate_limited"
            && result.failure.scope === "account_rate_limit" ? (
            <div className="grid gap-2 rounded-lg border border-amber-200 bg-amber-50 p-3 text-xs text-amber-900">
              <p>
                {t("dashboard.connectDialog.test.accountRateLimited", {
                  provider: result.failure.providerId || t("dashboard.connectDialog.test.providerUnknown"),
                  until: result.failure.retryAt
                    ? new Date(result.failure.retryAt).toLocaleString()
                    : t("dashboard.connectDialog.test.recoveryUnknownUntil"),
                })}
              </p>
              {share.canManage ? (
                <Button
                  size="sm"
                  variant="outline"
                  className="justify-self-start"
                  isDisabled={recoveryState === "running"}
                  onClick={recoveryState === "running" ? undefined : runRecovery}
                >
                  {recoveryState === "running" ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
                  {recoveryState === "running"
                    ? t("dashboard.connectDialog.test.recoveryRunning")
                    : t("dashboard.connectDialog.test.recoveryButton")}
                </Button>
              ) : null}
              {recoveryMsg ? <p className={recoveryState === "error" ? "text-red-700" : "text-emerald-700"}>{recoveryMsg}</p> : null}
            </div>
          ) : null}

          {result.response ? (
            <details className="group">
              <summary className="flex cursor-pointer list-none items-center gap-2 py-1 text-xs font-medium text-slate-600 marker:content-none [&::-webkit-details-marker]:hidden">
                <ChevronDown className="h-3.5 w-3.5 shrink-0 -rotate-90 text-slate-400 transition-transform group-open:rotate-0" />
                <span className="min-w-0 flex-1">{t("dashboard.connectDialog.test.responseToggle")}</span>
                <InlineCopyButton value={result.response.bodyText} t={t} />
              </summary>
              <div className="grid gap-3 py-1.5">
                <div className="grid gap-0.5">
                  <span className="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                    {t("dashboard.connectDialog.test.headers")}
                  </span>
                  <div className="max-h-28 overflow-y-auto font-mono text-[11px] text-slate-700">
                    {result.response.headers.map(([k, v], i) => (
                      <div key={i} className="flex gap-2 leading-relaxed">
                        <span className="shrink-0 text-muted-foreground">{k}:</span>
                        <span className="min-w-0 break-all">{v}</span>
                      </div>
                    ))}
                  </div>
                </div>
                <div className="grid gap-0.5">
                  <span className="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                    {t("dashboard.connectDialog.test.body")}
                  </span>
                  <pre className="max-h-48 overflow-y-auto whitespace-pre-wrap break-all text-[11px] leading-relaxed text-slate-800">
                    {result.response.bodyText || "(empty)"}
                  </pre>
                  {result.response.bodyTruncated ? (
                    <span className="text-[11px] text-muted-foreground">
                      {t("dashboard.connectDialog.test.bodyTruncated")}
                    </span>
                  ) : null}
                </div>
              </div>
            </details>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
