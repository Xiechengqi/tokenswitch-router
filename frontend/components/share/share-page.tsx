"use client";

import { needsGrantCapabilityReview, prepareGrantSettingsAttempt, prepareSettingsAttempt, type SettingsAttempt } from "@/lib/share-grant-capabilities";
import { ShareRequestLogs } from "@/components/dashboard/drawer-panels";
import {getSharePageRequestLogs, getSharePageRequestMetering, previewSharePageGrantCapabilities} from "@/lib/share-api";

import * as React from "react";
import { Alert, Button, Checkbox, Chip, Input, TextArea } from "@heroui/react";
import { KeyRound, Loader2, LogOut, Save } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useGrantCapabilityConfirm } from "@/lib/grant-capability-confirm";
import { useShareEditRetry } from "@/lib/use-share-edit-retry";
import { ShareUserGrantsEditor } from "@/components/dashboard/share-edit/share-user-grants-editor";
import { dismissSharePageSettingsEdit, abandonSharePageSettingsEdit, getSharePageAccountResetDetails, previewSharePageAccountReset, getShareApiAuth, getShareContext, getSharePageShare, getSharePageSettingsEdit, updateSharePageSettings, readShareApiCredentials, writeShareApiCredentials, clearShareApiCredentials, ShareApiError } from "@/lib/share-api";
import type { ShareApiAuthResponse, ShareApiContextResponse, ShareEditView, ShareView } from "@/lib/types";
import {
  buildShareSettingsPatch,
  draftFromShare,
  fromDateTimeLocal,
  PERMANENT_EXPIRES_AT_ISO,
  shareSettingsFieldErrors,
  shareSettingsHasFieldErrors,
  toDateTimeLocal,
  UNLIMITED_PARALLEL_LIMIT,
  UNLIMITED_TOKEN_LIMIT,
  type ShareSettingsDraft,
} from "@/lib/share-settings";
import {
  formatShareCeilingParallel,
  formatShareCeilingToken,
  ShareCeilingBar,
} from "@/components/dashboard/share-edit/share-ceiling-bar";
import { FieldGroup, TokenInputEcho } from "@/components/dashboard/share-edit/share-edit-shared";
import { ShareAccessModeField, ShareAccessQuotaSection } from "@/components/dashboard/share-edit/share-access-quota";
import { ShareEditStatusBanner, ShareEditSubheading } from "@/components/dashboard/share-edit/share-edit-section";
import { shareCardUrl } from "@/lib/dashboard-nav";
import { compactTokens, formatDateTime } from "@/lib/utils";
import { millionsInputToTokens, tokensToMillionsInput } from "@/lib/token-units";

function statusTone(online: boolean) {
  return online ? "success" : "default";
}

function tokenLabel(value: number) {
  return value < 0 ? "∞" : compactTokens(value);
}

function AuthPanel({
  auth,
  ownerEmail,
  dashboard,
  onAuthenticated,
}: {
  auth: ShareApiAuthResponse | null;
  ownerEmail?: string;
  dashboard?: string;
  onAuthenticated: () => Promise<unknown>;
}) {
  const { t } = useLocaleText();
  const initial = readShareApiCredentials();
  const [email, setEmail] = React.useState(initial.email || ownerEmail || "");
  const [token, setToken] = React.useState(initial.token || "");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");

  const submit = async () => {
    if (!email.trim() || !token.trim() || busy) return;
    setBusy(true);
    setError("");
    try {
      writeShareApiCredentials(email, token);
      const nextAuth = await getShareApiAuth(email, token);
      if (!nextAuth.authenticated) throw new Error(t("dashboard.shareLogin.invalid"));
      if (!nextAuth.canManage) throw new Error(t("dashboard.shareLogin.ownerOnly", {email:ownerEmail || ""}));
      await onAuthenticated();
    } catch (err) {
      clearShareApiCredentials();
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const logout = async () => {
    clearShareApiCredentials();
    setToken("");
    await onAuthenticated();
  };

  if (auth?.authenticated) {
    return (
      <div className="flex flex-col gap-2 rounded-lg border border-border bg-card px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="text-sm">
          <span className={auth.canManage ? "text-emerald-700" : "text-amber-700"}>
            {auth.canManage
              ? t("dashboard.shareLogin.owner", {email:auth.user?.email || "-"})
              : t("dashboard.shareLogin.ownerOnly", {email:ownerEmail || "-"})}
          </span>
        </div>
        <Button size="sm" variant="outline" onClick={() => void logout()}>
          <LogOut className="h-4 w-4" />
          {t("dashboard.shareLogin.signOut")}
        </Button>
      </div>
    );
  }

  return (
    <div className="rounded-lg border border-border bg-card px-4 py-3">
      {dashboard && <a href={dashboard} className="mb-3 inline-block text-sm font-medium text-primary underline underline-offset-2">{t("dashboard.shareLogin.manage")}</a>}
      <div className="grid gap-2 md:grid-cols-[minmax(180px,260px)_minmax(220px,1fr)_auto] md:items-center">
        <Input
          type="email"
          value={email}
          placeholder={ownerEmail || "owner@example.com"}
          onChange={(event) => setEmail(event.target.value)}
        />
        <Input
          type="password"
          autoComplete="off"
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          value={token}
          placeholder={t("account.apiKeys.admin")}
          onChange={(event) => setToken(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") void submit();
          }}
        />
        <Button variant="primary" isDisabled={busy || !email.trim() || !token.trim()} onClick={() => void submit()}>
          {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <KeyRound className="h-4 w-4" />}
          {t("dashboard.shareLogin.unlock")}
        </Button>
      </div>
      {error ? <div className="mt-2 text-xs text-red-600">{error}</div> : null}
    </div>
  );
}

function SharePageRequestLogs({ shareId, login }: { shareId: string; login: string }) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const [logs, setLogs] = React.useState<import("@/lib/types").ShareRequestLog[]>();
  const [error, setError] = React.useState(false);
  const [retry, setRetry] = React.useState(0);
  React.useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    setError(false);
    setLogs(undefined);
    void getSharePageRequestLogs(controller.signal)
      .then(rows => { if (!controller.signal.aborted) setLogs(rows); })
      .catch(() => { if (!controller.signal.aborted) setError(true); });
    return () => controller.abort();
  }, [login, open, retry]);
  return <details className="mt-4 border-t border-border pt-3" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary className="cursor-pointer text-sm font-medium">{t("dashboard.requestLogs")}</summary>
    {open && <div className="mt-3">
      {logs ? <ShareRequestLogs logs={logs} meteringShareId={shareId} meteringRequest={getSharePageRequestMetering} meteringLogin={login} />
        : error ? <button type="button" className="text-sm underline" onClick={() => setRetry(n => n + 1)}>{t("common.retry")}</button>
        : <p role="status" className="text-sm">{t("common.loading")}</p>}
    </div>}
  </details>;
}

/** The config revision an applied edit produced. The server stamps the base revision on the stored patch. */
function appliedConfigRevision(edit: ShareEditView, sentBase?: number) {
  const base = edit.patch?.editContext?.expectedConfigRevision ?? sentBase;
  return base === undefined ? undefined : base + 1;
}

type PendingShareEdit = { id: string; baseConfigRevision?: number; unconfirmedMessage?: string };

function ShareSettingsForm({
  share,
  editable,
  onSaved,
}: {
  share: ShareView;
  editable: boolean;
  onSaved: () => Promise<boolean | void>;
}) {
  const { locale, t } = useLocaleText();
  const grantConfirm = useGrantCapabilityConfirm({
    title: t("dashboard.grantCapability.confirmTitle"),
    confirm: t("dashboard.grantCapability.confirmAction"),
    cancel: t("common.cancel"),
  });
  const [draft, setDraft] = React.useState<ShareSettingsDraft>(() => draftFromShare(share));
  const [baseline, setBaseline] = React.useState(share);
  const dirtyRef = React.useRef(false);
  const [reloadKey, setReloadKey] = React.useState(0);
  const savingRef = React.useRef(false);
  const settingsAttempt = React.useRef<SettingsAttempt | undefined>(undefined);
  // Set when the next Share snapshot must replace the draft: after a save
  // lands, or when the user resets onto the remote version.
  const replaceDraftRef = React.useRef(false);
  const [pendingEdit, setPendingEdit] = React.useState<PendingShareEdit | null>(null);
  // The last edit that reached a terminal state, with the config revision it
  // produced when applied. Until a snapshot shows that revision the form stays
  // locked, so a failed refresh never leaves the old values editable. A
  // snapshot that still lists a rejected edit as pending is merely stale.
  const [settledEdit, setSettledEdit] = React.useState<{ id: string; configRevision?: number } | null>(null);
  const [expiryPermanent, setExpiryPermanent] = React.useState(() => draft.expiresAt === PERMANENT_EXPIRES_AT_ISO || new Date(draft.expiresAt).getUTCFullYear() >= 2099);
  const [expiryLocal, setExpiryLocal] = React.useState(() => toDateTimeLocal(draft.expiresAt));
  const [tokenUnlimited, setTokenUnlimited] = React.useState(draft.tokenLimit === UNLIMITED_TOKEN_LIMIT);
  const [tokenLimitInput, setTokenLimitInput] = React.useState(() =>
    draft.tokenLimit === UNLIMITED_TOKEN_LIMIT ? "" : tokensToMillionsInput(draft.tokenLimit),
  );
  const [parallelUnlimited, setParallelUnlimited] = React.useState(draft.parallelLimit === UNLIMITED_PARALLEL_LIMIT);
  const [busy, setBusy] = React.useState(false);
  const [notice, setNotice] = React.useState("");
  const [error, setError] = React.useState("");

  const applyDraft = (next: ShareSettingsDraft) => {
    setBaseline(share);
    setDraft(next);
    setExpiryPermanent(next.expiresAt === PERMANENT_EXPIRES_AT_ISO || new Date(next.expiresAt).getUTCFullYear() >= 2099);
    setExpiryLocal(toDateTimeLocal(next.expiresAt));
    setTokenUnlimited(next.tokenLimit === UNLIMITED_TOKEN_LIMIT);
    setTokenLimitInput(
      next.tokenLimit === UNLIMITED_TOKEN_LIMIT ? "" : tokensToMillionsInput(next.tokenLimit),
    );
    setParallelUnlimited(next.parallelLimit === UNLIMITED_PARALLEL_LIMIT);
  };

  React.useEffect(() => {
    if (baseline.shareId === share.shareId && !replaceDraftRef.current && (dirtyRef.current || savingRef.current)) return;
    replaceDraftRef.current = false;
    applyDraft(draftFromShare(share));
  }, [share, reloadKey]);

  // An edit queued earlier (another tab, or before a reload) still locks the
  // form, so follow its receipt as if this page had queued it.
  const sharePendingEditId = share.activeEdit?.status === "pending" ? share.activeEdit.id : null;
  const settledEditId = settledEdit?.id;
  React.useEffect(() => {
    if (sharePendingEditId && sharePendingEditId !== settledEditId) {
      setPendingEdit((current) => current ?? { id: sharePendingEditId });
    }
  }, [sharePendingEditId, settledEditId]);
  const staleSnapshot = !!settledEditId && sharePendingEditId === settledEditId;
  const savedRevision = settledEdit?.configRevision;
  const behindSavedRevision = savedRevision !== undefined && (share.configRevision ?? 0) < savedRevision;
  const awaitingRefresh = staleSnapshot || behindSavedRevision;
  const awaitingBaseline = savedRevision !== undefined && (baseline.configRevision ?? 0) < savedRevision;


  React.useEffect(() => {
    if (!pendingEdit) return;
    const { id, baseConfigRevision, unconfirmedMessage } = pendingEdit;
    const auth = readShareApiCredentials();
    let active = true;
    let delay = 2000;
    let timer: ReturnType<typeof setTimeout>;
    const readEdit = async (): Promise<ShareEditView | null> => {
      try {
        return await getSharePageSettingsEdit(id, auth);
      } catch (err) {
        if (!active || unconfirmedMessage === undefined || !(err instanceof ShareApiError) || err.status !== 404) throw err;
      }
      const verdict = await abandonSharePageSettingsEdit(id, auth);
      return verdict.outcome === "exists" ? verdict.edit : null;
    };
    const check = async () => {
      try {
        const edit = await readEdit();
        if (!active) return;
        if (!edit) {
          const attempt = settingsAttempt.current;
          settingsAttempt.current = attempt?.operationId === id ? { ...attempt, operationId: crypto.randomUUID() } : undefined;
          setSettledEdit({ id });
          setPendingEdit(null);
          setNotice("");
          setError(t("dashboard.shareEditNotSaved", { error: unconfirmedMessage ?? t("dashboard.operationRejected") }));
          await onSaved().catch(() => false);
          return;
        }
        if (edit.status === "applied") {
          settingsAttempt.current = undefined;
          replaceDraftRef.current = true;
          setSettledEdit({ id, configRevision: appliedConfigRevision(edit, baseConfigRevision) });
          setPendingEdit(null);
          setNotice(t("dashboard.shareEditApplied"));
          await onSaved().catch(() => false);
          return;
        }
        if (edit.status === "rejected") {
          settingsAttempt.current = undefined;
          setSettledEdit({ id });
          setPendingEdit(null);
          setNotice("");
          setError(edit.errorMessage || t("dashboard.operationRejected"));
          await onSaved().catch(() => false);
          retry.recover({ error: edit.errorMessage, patch: edit.patch, baseRevision: edit.patch?.editContext?.expectedConfigRevision });
          return;
        }
        if (edit.status === "pending" && unconfirmedMessage !== undefined) {
          setPendingEdit({ id, baseConfigRevision });
          setNotice(t("dashboard.shareEditQueued"));
          return;
        }
        delay = 2000;
      } catch {
        delay = Math.min(delay * 2, 30000);
      }
      if (active) timer = setTimeout(check, delay);
    };
    timer = setTimeout(check, 1000);
    return () => { active = false; clearTimeout(timer); };
  }, [pendingEdit, onSaved, t]);

  // The snapshot predates the settled edit: re-read it (2s, doubling to 30s,
  // and when the tab becomes visible) until it catches up, which also lets
  // the saved values replace the draft.
  React.useEffect(() => {
    if (!awaitingRefresh) return;
    let active = true;
    let refreshing = false;
    let delay = 2000;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      if (!active || refreshing) return;
      clearTimeout(timer);
      refreshing = true;
      await onSaved().catch(() => false);
      refreshing = false;
      if (!active) return;
      timer = setTimeout(refresh, delay);
      delay = Math.min(delay * 2, 30000);
    };
    const onVisible = () => { if (document.visibilityState === "visible") void refresh(); };
    timer = setTimeout(refresh, delay);
    delay *= 2;
    document.addEventListener("visibilitychange", onVisible);
    return () => { active = false; clearTimeout(timer); document.removeEventListener("visibilitychange", onVisible); };
  }, [awaitingRefresh, onSaved]);

  const effectiveDraft = React.useMemo<ShareSettingsDraft>(() => {
    const expiresAt = expiryPermanent
      ? (new Date(baseline.expiresAt).getUTCFullYear() >= 2099 ? baseline.expiresAt : PERMANENT_EXPIRES_AT_ISO)
      : expiryLocal === toDateTimeLocal(baseline.expiresAt) ? baseline.expiresAt : fromDateTimeLocal(expiryLocal);
    return {
      ...draft,
      tokenLimit: tokenUnlimited
        ? UNLIMITED_TOKEN_LIMIT
        : millionsInputToTokens(tokenLimitInput) ?? 0,
      parallelLimit: parallelUnlimited ? UNLIMITED_PARALLEL_LIMIT : draft.parallelLimit,
      expiresAt,
    };
  }, [draft, expiryLocal, expiryPermanent, parallelUnlimited, tokenLimitInput, tokenUnlimited, baseline.expiresAt]);
  const retry = useShareEditRetry(share, draftFromShare(baseline), effectiveDraft, draftFromShare,
    previewSharePageAccountReset, (_, next) => applyDraft(next), setError, t);
  const locked = busy || retry.refreshing || !!pendingEdit || (!!sharePendingEditId && !staleSnapshot) || awaitingBaseline;
  const settingsPatch = buildShareSettingsPatch(effectiveDraft, baseline);
  const capabilityReviewNeeded = !!baseline.grantCapabilityPolicy && needsGrantCapabilityReview(settingsPatch, baseline.userGrants ?? {});
  const dirty = Object.keys(settingsPatch).length > 0 || capabilityReviewNeeded;
  dirtyRef.current = dirty;
  const fieldErrors = shareSettingsFieldErrors(effectiveDraft);
  const formInvalid = retry.needsConversion || shareSettingsHasFieldErrors(fieldErrors);
  const ceilingInvalid =
    fieldErrors.tokenLimit || fieldErrors.parallelLimit || fieldErrors.expiresAt;
  const firstValidationMessage = fieldErrors.description
    ? t("dashboard.shareSettings.invalidDescription")
    : fieldErrors.tokenLimit
      ? t("dashboard.shareSettings.invalidToken")
      : fieldErrors.parallelLimit
        ? t("dashboard.shareSettings.invalidParallel")
        : fieldErrors.expiresAt
          ? t("dashboard.shareSettings.invalidExpiry")
          : "";
  const defaultUserPolicy = {
    parallelLimit:
      effectiveDraft.parallelLimit === UNLIMITED_PARALLEL_LIMIT
        ? undefined
        : effectiveDraft.parallelLimit,
    tokenLimit:
      effectiveDraft.tokenLimit === UNLIMITED_TOKEN_LIMIT
        ? undefined
        : effectiveDraft.tokenLimit,
    tokenPeriod: "lifetime" as const,
    expiresAt: expiryPermanent
      ? undefined
      : new Date(effectiveDraft.expiresAt).getTime(),
  };

  const save = async () => {
    if (!editable || locked || savingRef.current || formInvalid || !dirty) return;
    savingRef.current = true;
    const auth = readShareApiCredentials();
    setBusy(true);
    setError("");
    setNotice("");
    const baseConfigRevision = baseline.configRevision;
    let operationId: string | undefined;
    try {
      const attemptParams = {
        previous: settingsAttempt.current,
        shareId: share.shareId, revision: baseConfigRevision ?? 0, patch: settingsPatch,
        login: JSON.stringify(auth),
      };
      const attempt = capabilityReviewNeeded
        ? await prepareGrantSettingsAttempt({
          ...attemptParams, request: previewSharePageGrantCapabilities, zh: locale.startsWith("zh"),
          confirm: grantConfirm.confirm,
        })
        : prepareSettingsAttempt(attemptParams);
      if (!attempt) return;
      settingsAttempt.current = attempt;
      operationId = attempt.operationId;
      const result = await updateSharePageSettings(attempt.patch, baseConfigRevision, operationId, auth);
      settingsAttempt.current = undefined;
      if (result.appliedSynchronously) {
        replaceDraftRef.current = true;
        setSettledEdit({ id: result.edit.id, configRevision: appliedConfigRevision(result.edit, baseConfigRevision) });
      } else setPendingEdit({ id: result.edit.id, baseConfigRevision });
      setNotice(
        result.appliedSynchronously
          ? t("dashboard.shareEditApplied")
          : t("dashboard.shareEditQueued"),
      );
      await onSaved().catch(() => false);
    } catch (err) {
      const current = readShareApiCredentials();
      if (auth.email !== current.email || auth.token !== current.token) return;
      const message = err instanceof Error && err.message === "GRANT_PREVIEW_EXPIRED" ? t("dashboard.grantCapability.previewExpired") : err instanceof Error ? err.message : String(err);
      const outcomeUnknown = !(err instanceof ShareApiError) || err.status >= 500 || err.status === 408;
      if (outcomeUnknown && operationId) {
        setPendingEdit({ id: operationId, baseConfigRevision, unconfirmedMessage: message });
        setNotice(t("dashboard.shareEditConfirming"));
        return;
      }
      settingsAttempt.current = undefined;
      setError(message);
      await onSaved().catch(() => false);
      if (!outcomeUnknown) retry.recover({ error: err, patch: settingsPatch, baseRevision: baseConfigRevision });
    } finally {
      savingRef.current = false;
      setBusy(false);
    }
  };

  return (
    <fieldset className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4" disabled={locked}>
      {grantConfirm.dialog}
      {share.activeEdit?.status === "rejected" ? (
        <ShareEditStatusBanner share={share} t={t} dismiss={(_, id) => dismissSharePageSettingsEdit(id)} refresh={() => {
          if (error === share.activeEdit?.errorMessage) setError("");
          return onSaved();
        }} />
      ) : null}
      {awaitingRefresh && !error ? <Alert status="warning">{t("dashboard.shareEditRefreshing")}</Alert>
        : notice ? <Alert status="success" className="!text-slate-900">{notice}</Alert> : null}
      {error ? <Alert status="danger" className="!text-slate-900">{error}</Alert> : null}
      {dirty && baseline.configRevision !== share.configRevision ? (
        <Alert status="warning">
          {t("dashboard.shareEditRemoteChanged")}
          <Button variant="ghost" onClick={() => { settingsAttempt.current = undefined; replaceDraftRef.current = true; retry.clearProjection(); setReloadKey((value) => value + 1); }} isDisabled={busy}>
            {t("common.reset")}
          </Button>
        </Alert>
      ) : null}
      {firstValidationMessage ? (
        <Alert status="warning" className="!text-slate-900">{firstValidationMessage}</Alert>
      ) : null}

      <div className="grid gap-4 lg:grid-cols-2">
        <label className="grid gap-1 text-sm">
          <span className="text-xs font-medium text-muted-foreground">{t("dashboard.field.description")}</span>
          <TextArea
            value={draft.description}
            maxLength={200}
            disabled={!editable}
            onChange={(event) => setDraft((current) => ({ ...current, description: event.target.value }))}
          />
        </label>

        <label className="grid gap-1 text-sm">
          <span className="text-xs font-medium text-muted-foreground">{t("dashboard.field.subdomain")}</span>
          <Input value={share.subdomain} disabled />
        </label>
      </div>


      <ShareAccessQuotaSection
        t={t}
        access={
          <ShareAccessModeField
            t={t}
            freeAccess={draft.freeAccess}
            disabled={!editable}
            onChange={editable ? (freeAccess) => setDraft((current) => ({ ...current, freeAccess })) : undefined}
          />
        }
        ceiling={
          <ShareCeilingBar
            t={t}
            tokenDisplay={formatShareCeilingToken(effectiveDraft.tokenLimit, tokenUnlimited, t, locale)}
            parallelDisplay={formatShareCeilingParallel(effectiveDraft.parallelLimit, parallelUnlimited, t)}
            expiryDisplay={
              expiryPermanent
                ? t("dashboard.userLimit.permanent")
                : formatDateTime(effectiveDraft.expiresAt, locale) || "—"
            }
            editable={editable}
            invalid={ceilingInvalid}
          >
            <div className="grid gap-3 md:grid-cols-3">
              <FieldGroup label={t("dashboard.field.tokenLimit")} invalid={fieldErrors.tokenLimit}>
                <div className="grid gap-2">
                  <Input
                    type="text"
                    inputMode="decimal"
                    aria-label={t("dashboard.field.tokenLimit")}
                    value={tokenUnlimited ? "" : tokenLimitInput}
                    placeholder={t("common.unlimited")}
                    disabled={!editable || tokenUnlimited}
                    onChange={(event) => setTokenLimitInput(event.target.value)}
                  />
                  {!tokenUnlimited ? <TokenInputEcho value={tokenLimitInput} /> : null}
                  <Checkbox isSelected={tokenUnlimited} isDisabled={!editable} onChange={(value: boolean) => setTokenUnlimited(value)}>
                    <Checkbox.Control><Checkbox.Indicator /></Checkbox.Control>
                    <Checkbox.Content><span className="text-xs text-muted-foreground">{t("common.unlimited")}</span></Checkbox.Content>
                  </Checkbox>
                </div>
              </FieldGroup>
              <FieldGroup label={t("dashboard.field.parallelLimit")} invalid={fieldErrors.parallelLimit}>
                <div className="grid gap-2">
                  <Input
                    type="number"
                    min={1}
                    aria-label={t("dashboard.field.parallelLimit")}
                    value={parallelUnlimited ? "" : String(draft.parallelLimit)}
                    placeholder={t("common.unlimited")}
                    disabled={!editable || parallelUnlimited}
                    onChange={(event) => setDraft((current) => ({ ...current, parallelLimit: Number.parseInt(event.target.value, 10) || 0 }))}
                  />
                  <Checkbox isSelected={parallelUnlimited} isDisabled={!editable} onChange={(value: boolean) => setParallelUnlimited(value)}>
                    <Checkbox.Control><Checkbox.Indicator /></Checkbox.Control>
                    <Checkbox.Content><span className="text-xs text-muted-foreground">{t("common.unlimited")}</span></Checkbox.Content>
                  </Checkbox>
                </div>
              </FieldGroup>
              <FieldGroup label={t("dashboard.field.expiresAt")} invalid={fieldErrors.expiresAt}>
                <div className="grid gap-2">
                  <Input
                    type="datetime-local"
                    aria-label={t("dashboard.field.expiresAt")}
                    value={expiryLocal}
                    disabled={!editable || expiryPermanent}
                    onChange={(event) => setExpiryLocal(event.target.value)}
                  />
                  <Checkbox isSelected={expiryPermanent} isDisabled={!editable} onChange={(value: boolean) => setExpiryPermanent(value)}>
                    <Checkbox.Control><Checkbox.Indicator /></Checkbox.Control>
                    <Checkbox.Content><span className="text-xs text-muted-foreground">{t("dashboard.permanent")}</span></Checkbox.Content>
                  </Checkbox>
                </div>
              </FieldGroup>
            </div>
          </ShareCeilingBar>
        }
        users={
          editable ? (
            <ShareUserGrantsEditor grantCapabilities={baseline.grantCapabilityPolicy} shareTokenLimit={effectiveDraft.tokenLimit}
              retryPreview={retry.projection}
              accountDetailsRequest={getSharePageAccountResetDetails} accountPreviewRequest={previewSharePageAccountReset}
              grantCapabilityRequest={previewSharePageGrantCapabilities} configRevision={baseline.configRevision}
              value={draft.userGrants}
              ownerEmail={share.ownerEmail || ""}
              defaultPolicy={defaultUserPolicy}
              supportedPeriods={share.supportedUserTokenPeriods}
              t={t}
              shareId={share.shareId}
              disabled={locked}
              usageEdits={draft.userUsageEdits}
              savedGrants={baseline.userGrants}
              valueUsageInitializations={draft.userValueUsageInitializations}
              onValueUsageInitializationsChange={(userValueUsageInitializations) => setDraft((current) => ({ ...current, userValueUsageInitializations }))}
              onUsageEditsChange={(userUsageEdits) => setDraft((current) => ({ ...current, userUsageEdits }))}
              onChange={(userGrants) => {
                retry.clearProjection();
                setDraft((current) => ({ ...current, capabilityConsent: undefined, userGrants }));
              }}
              freeAccess={draft.freeAccess}
            />
          ) : (
            <div className="grid gap-2">
              <ShareEditSubheading>{t("dashboard.userLimit.usersHeading")}</ShareEditSubheading>
              <div className="flex flex-wrap gap-2">
                {Object.values(draft.userGrants)
                  .filter((grant) => grant.active !== false)
                  .map((grant) => (
                    <Chip key={grant.email} size="sm" variant="soft">
                      {grant.email}
                    </Chip>
                  ))}
              </div>
            </div>
          )
        }
      />

      {editable ? (
        <div className="flex justify-end">
          <Button variant="primary" isDisabled={locked || formInvalid || !dirty} onClick={() => void save()}>
            {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <Save className="h-4 w-4" />}
            {t("common.save")}
          </Button>
        </div>
      ) : null}
    </fieldset>
  );
}

export function SharePage() {
  const [context, setContext] = React.useState<ShareApiContextResponse | null>(null);
  const [share, setShare] = React.useState<ShareView | null>(null);
  const [auth, setAuth] = React.useState<ShareApiAuthResponse | null>(null);
  const [loading, setLoading] = React.useState(true);
  const [error, setError] = React.useState("");
  const [currentHost, setCurrentHost] = React.useState("");
  const loadSequence = React.useRef(0);
  const loadedCredentials = React.useRef(readShareApiCredentials());
  const editable = Boolean(auth?.canManage && share?.canEditSettings);

  // Resolves true only when this call stored a fresh snapshot.
  const load = React.useCallback(async (): Promise<boolean> => {
    const sequence = ++loadSequence.current;
    const credentials = readShareApiCredentials();
    if (credentials.email !== loadedCredentials.current.email || credentials.token !== loadedCredentials.current.token) {
      setShare(null);
      setAuth(null);
      loadedCredentials.current = credentials;
    }
    setLoading(true);
    try {
      const shareContext = await getShareContext();
      if (sequence !== loadSequence.current) return false;
      setContext(shareContext);
      const shareResponse = await getSharePageShare();
      if (sequence !== loadSequence.current) return false;
      setShare(shareResponse.share);
      setAuth(shareResponse.auth);
      setError("");
      return true;
    } catch (err) {
      if (sequence !== loadSequence.current || (err instanceof DOMException && err.name === "AbortError")) return false;
      if (err instanceof ShareApiError && (err.status === 401 || err.status === 403)) {
        setShare(null);
        setAuth({ authenticated: false, canManage: false });
        setError("");
      } else {
        setError(err instanceof Error ? err.message : String(err));
      }
      return false;
    } finally {
      if (sequence === loadSequence.current) setLoading(false);
    }
  }, []);

  React.useEffect(() => {
    load().catch(console.error);
  }, [load]);

  React.useEffect(() => {
    setCurrentHost(window.location.host || window.location.hostname || "");
  }, []);

  return (
    <main className="min-h-screen bg-background px-4 py-5 text-foreground">
      <div className="mx-auto grid max-w-5xl gap-5">
        <header className="flex flex-col gap-3 border-b border-border pb-4 sm:flex-row sm:items-end sm:justify-between">
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h1 className="text-2xl font-semibold tracking-normal">{share?.shareName || context?.subdomain || "Share"}</h1>
              {share ? <Chip color={statusTone(share.isOnline)} size="sm" variant="soft">{share.isOnline ? "online" : share.shareStatus}</Chip> : null}
            </div>
            <p className="mt-1 break-all text-sm text-muted-foreground">{currentHost || context?.subdomain || "Loading share..."}</p>
          </div>
          {share ? (
            <div className="grid gap-1 text-right text-xs text-muted-foreground">
              <span>Owner: {share.ownerEmail || "-"}</span>
              <span>Usage: {tokenLabel(share.tokensUsed)} / {tokenLabel(share.tokenLimit)}</span>
            </div>
          ) : null}
        </header>

        {context ? (
          <AuthPanel dashboard={context?.routerOrigin ? shareCardUrl(context.routerOrigin,context.shareId) : undefined} auth={auth} ownerEmail={share?.ownerEmail} onAuthenticated={load} />
        ) : null}

        {error ? <Alert status="danger" className="!text-slate-900">{error}</Alert> : null}
        {loading && !share ? <div className="py-16 text-center text-sm text-muted-foreground">Loading...</div> : null}

        {share ? (
          <section className="grid gap-4 rounded-lg border border-border bg-card p-4">
            <div className="grid gap-3 sm:grid-cols-3">
              <div>
                <div className="text-xs uppercase text-muted-foreground">App</div>
                <div className="mt-1 font-medium">{share.appType}</div>
              </div>
              <div>
                <div className="text-xs uppercase text-muted-foreground">Parallel</div>
                <div className="mt-1 font-medium">{share.activeRequests} / {share.parallelLimit < 0 ? "∞" : share.parallelLimit}</div>
              </div>
              <div>
                <div className="text-xs uppercase text-muted-foreground">Expires</div>
                <div className="mt-1 font-medium">{share.expiresAt ? formatDateTime(share.expiresAt) : "-"}</div>
              </div>
            </div>
            <ShareSettingsForm share={share} editable={editable} onSaved={load} />
            {auth?.canManage ? <SharePageRequestLogs key={share.shareId} shareId={share.shareId} login={JSON.stringify(loadedCredentials.current)} /> : null}
          </section>
        ) : null}
      </div>
    </main>
  );
}
