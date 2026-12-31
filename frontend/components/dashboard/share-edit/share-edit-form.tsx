"use client";
import { ShareCatalogPanel } from "../share-catalog-panel";
import {ShareProtection} from "./share-protection";
import { needsGrantCapabilityReview, prepareGrantSettingsAttempt, prepareSettingsAttempt, type SettingsAttempt } from "@/lib/share-grant-capabilities";

import { Checkbox, Input } from "@heroui/react";
import * as React from "react";
import { EmptyBlock } from "@/components/dashboard/drawer-panels";
import {
  DEFAULT_PARALLEL_LIMIT,
  DEFAULT_TOKEN_LIMIT,
  UNLIMITED_PARALLEL_LIMIT,
  type TFn,
} from "@/components/dashboard/share-dashboard-utils";
import { resolveShareCoreApp, shareProviderSupportedApps } from "@/lib/share-app";
import type { AccountResetPreview, ShareEditView, ShareView } from "@/lib/types";
import { withLocalChanges } from "@/lib/share-settings-retry";
import { useShareEditRetry } from "@/lib/use-share-edit-retry";
import { abandonShareSettingsEdit, ApiError, getShareSettingsEdit, isShareEditAbandoned, previewShareAccountReset, previewShareGrantCapabilities, updateShareSettings } from "@/lib/api";
import { readAuthState, type AuthState } from "@/lib/auth";
import { loginContextKey, sameLoginContext } from "@/lib/password-auth";
import { publishValueQuotaStatuses } from "@/lib/use-share-value-quota";
import { millionsInputToTokens, tokensToMillionsInput } from "@/lib/token-units";
import { formatDateTime } from "@/lib/utils";
import {
  buildShareEditDraft,
  buildShareEditPatch,
  shareEditPatchFingerprint,
  type PriceApp,
  type ShareEditDraft,
} from "./share-edit-draft";
import type { useSharePolicyEditors } from "./share-policy-editors";
import { usePolicyConfirm } from "./share-policy-confirm";
import { saveAfterPolicyReview, shareLimitNotice } from "./share-policy-review";
import { ShareEditMarketFields } from "./share-edit-market-fields";
import {
  formatShareCeilingParallel,
  formatShareCeilingToken,
  ShareCeilingBar,
} from "./share-ceiling-bar";
import { FieldGroup, TokenInputEcho } from "./share-edit-shared";
import { ShareAccessModeField, ShareAccessQuotaSection } from "./share-access-quota";
import { ShareUserGrantsEditor } from "./share-user-grants-editor";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useGrantCapabilityConfirm } from "@/lib/grant-capability-confirm";

function shareUserGrantsFingerprint(share: ShareView | null) {
  if (!share) return "";
  return JSON.stringify(
    Object.entries(share.userGrants || {})
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([email, grant]) => [
        email,
        grant.active,
        grant.role,
        grant.revision ?? 0,
        grant.policy,
      ]),
  );
}

export type ShareEditFormApi = {
  liveShare: ShareView;
  draft: ShareEditDraft;
  shareApp?: PriceApp;
  activeShareApps: PriceApp[];
  busy: boolean;
  locked: boolean;
  remoteRefreshPending: boolean;
  retryPreview?: AccountResetPreview;
  clearRetryPreview: () => void;
  error: string;
  notice: string;
  descriptionLength: number;
  descriptionInvalid: boolean;
  tokenInvalid: boolean;
  parallelInvalid: boolean;
  expiryInvalid: boolean;
  appApiInvalid: boolean;
  formInvalid: boolean;
  settingsDirty: boolean;
  isDirty: boolean;
  setError: (value: string) => void;
  setNotice: (value: string) => void;
  onDescriptionChange: (value: string) => void;
  onDraftChange: (updater: (current: ShareEditDraft) => ShareEditDraft) => void;
  handleTokenUnlimited: (checked: boolean) => void;
  handleParallelUnlimited: (checked: boolean) => void;
  resetDraft: () => void;
  save: () => Promise<void>;
  confirmDialogs: React.ReactNode;
};

export function useShareEditForm({
  share,
  t,
  onSaved,
  onClose,
  policies,
}: {
  policies?: ReturnType<typeof useSharePolicyEditors>;
  share: ShareView | null;
  t: TFn;
  onSaved: (result: { appliedSynchronously: boolean }) => Promise<void>;
  onClose: () => void;
}): ShareEditFormApi | null {
  const { locale, t: translate } = useLocaleText();
  const policyConfirm = usePolicyConfirm();
  const grantConfirm = useGrantCapabilityConfirm({
    title: translate("dashboard.grantCapability.confirmTitle"),
    confirm: translate("dashboard.grantCapability.confirmAction"),
    cancel: translate("common.cancel"),
  });
  const [draft, setDraft] = React.useState<ShareEditDraft | null>(null);
  const [baseDraft, setBaseDraft] = React.useState<ShareEditDraft | null>(null);
  const [baseShare, setBaseShare] = React.useState<ShareView | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [notice, setNotice] = React.useState("");
  const [savedPolicyBundles, setSavedPolicyBundles] = React.useState<string[]>([]);
  const [remoteRefreshPending, setRemoteRefreshPending] = React.useState(false);
  // `unconfirmed`: the PATCH outcome is unknown (lost response, 5xx, 408), so
  // the receipt decides whether it landed. `error` is that PATCH failure.
  const [pendingEdit, setPendingEdit] = React.useState<{
    id: string; shareId: string; auth: AuthState; unconfirmed?: boolean; error?: string;
  } | null>(null);
  // A receipt already reported terminal; a stale snapshot that still lists
  // this edit as pending must not keep the form locked.
  const [settledEditId, setSettledEditId] = React.useState<string | null>(null);
  const draftRef = React.useRef<ShareEditDraft | null>(null);
  const baseDraftRef = React.useRef<ShareEditDraft | null>(null);
  const baseShareRef = React.useRef<ShareView | null>(null);
  const savingRef = React.useRef(false);
  const settingsAttempt = React.useRef<SettingsAttempt | undefined>(undefined);
  const sessionRef = React.useRef(0);
  React.useEffect(() => {
    sessionRef.current += 1;
    setSavedPolicyBundles([]);
    savingRef.current = false;
    settingsAttempt.current = undefined;
    setBusy(false);
    setPendingEdit(null);
    setSettledEditId(null);
    return () => { sessionRef.current += 1; };
  }, [share?.shareId]);

  const liveShare = share || baseShare;
  const activeShareApps = React.useMemo(() => shareProviderSupportedApps(liveShare), [liveShare]);
  const shareApp = activeShareApps[0] ?? resolveShareCoreApp(liveShare);
  const applyDraft = React.useCallback((next: ShareEditDraft) => setDraft(next), []);
  const activeEdit = liveShare?.activeEdit;
  const stalePending = activeEdit?.status === "pending" && activeEdit.id === settledEditId;
  const retry = useShareEditRetry(share, baseDraft, draft, buildShareEditDraft, previewShareAccountReset, (latest, next) => {
    if (!share || !baseDraft || !draft) return;
    // A limit and its unlimited switch form a single value.
    if (draft.tokenLimitInput !== baseDraft.tokenLimitInput) next.tokenLimitUnlimited = draft.tokenLimitUnlimited;
    if (draft.parallelLimitInput !== baseDraft.parallelLimitInput) next.parallelLimitUnlimited = draft.parallelLimitUnlimited;
    if (draft.expiresAtInput !== baseDraft.expiresAtInput) next.expiresPermanent = draft.expiresPermanent;
    next.enabledApps = withLocalChanges(baseDraft.enabledApps, draft.enabledApps, latest.enabledApps);
    setBaseShare(share);
    setBaseDraft(latest);
    applyDraft(next);
    setRemoteRefreshPending(false);
  }, setError, t);
  const locked = Boolean(pendingEdit || (!stalePending && (activeEdit?.status === "pending" || liveShare?.canEditSettings === false)));
  draftRef.current = draft;
  baseDraftRef.current = baseDraft;
  baseShareRef.current = baseShare;

  React.useEffect(() => {
    if (!pendingEdit || pendingEdit.shareId !== share?.shareId) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    let delay = 2000;
    // The receipt, or for a PATCH that settled without an answer and left no
    // receipt, the server's verdict after fencing that operation id off.
    const readEdit = async (): Promise<ShareEditView | null> => {
      try {
        return await getShareSettingsEdit(pendingEdit.shareId, pendingEdit.id, pendingEdit.auth);
      } catch (err) {
        if (disposed || !pendingEdit.unconfirmed || !(err instanceof ApiError) || err.status !== 404) throw err;
      }
      const verdict = await abandonShareSettingsEdit(pendingEdit.shareId, pendingEdit.id, pendingEdit.auth);
      return verdict.outcome === "exists" ? verdict.edit : null;
    };
    const check = async () => {
      try {
        const edit = await readEdit();
        if (disposed) return;
        if (!edit) {
          // Abandoned: that id is fenced off for good. Keep the reviewed
          // consent so a retry is not asked again, under a new id.
          const abandoned = settingsAttempt.current;
          settingsAttempt.current = abandoned?.operationId === pendingEdit.id
            ? { ...abandoned, operationId: crypto.randomUUID() }
            : undefined;
          const reason = pendingEdit.error || t("dashboard.operationRejected");
          setSettledEditId(pendingEdit.id);
          setPendingEdit(null);
          setNotice("");
          setError(translate("dashboard.shareEditNotSaved", { error: reason }));
          await onSaved({ appliedSynchronously: false }).catch(() => undefined);
          return;
        }
        if (edit.status === "applied") {
          settingsAttempt.current = undefined;
          setSettledEditId(pendingEdit.id);
          setPendingEdit(null);
          onClose();
          await onSaved({ appliedSynchronously: true }).catch(() => undefined);
          return;
        }
        if (edit.status === "rejected") {
          settingsAttempt.current = undefined;
          setSettledEditId(pendingEdit.id);
          setPendingEdit(null);
          setNotice("");
          setError(edit.errorMessage || t("dashboard.operationRejected"));
          await onSaved({ appliedSynchronously: false }).catch(() => undefined);
          retry.recover({ error: edit.errorMessage, patch: edit.patch, baseRevision: edit.patch?.editContext?.expectedConfigRevision });
          return;
        }
        if (pendingEdit.unconfirmed) {
          // The server stored the edit; it is queued for an offline client.
          setPendingEdit({ ...pendingEdit, unconfirmed: false });
          setNotice(t("dashboard.shareEditQueued"));
          return;
        }
        delay = 2000;
      } catch {
        if (disposed) return;
        // An unreadable receipt or verdict is not a failed write: keep the
        // form locked and ask again, backing off to 30s.
        delay = Math.min(delay * 2, 30000);
      }
      if (!disposed) timer = setTimeout(check, delay);
    };
    timer = setTimeout(check, 1000);
    return () => { disposed = true; clearTimeout(timer); };
  }, [pendingEdit, share?.shareId, onSaved, onClose, t, translate, retry.recover]);

  React.useEffect(() => {
    if (!share) {
      setBaseShare(null);
      setBaseDraft(null);
      setDraft(null);
      setRemoteRefreshPending(false);
      setError("");
      setNotice("");
      return;
    }
    if (retry.refreshing) return;
    const incoming = buildShareEditDraft(share);
    const currentBaseShare = baseShareRef.current;
    const currentBaseDraft = baseDraftRef.current;
    const currentDraft = draftRef.current;
    if (!currentBaseShare || currentBaseShare.shareId !== share.shareId) {
      setBaseShare(share);
      setBaseDraft(incoming);
      applyDraft(incoming);
      setRemoteRefreshPending(false);
      setError("");
      setNotice("");
      return;
    }
    const sameRevision = (currentBaseShare.configRevision ?? 0) === (share.configRevision ?? 0);
    const sameFingerprint = Object.keys(
      buildShareEditPatch(incoming, currentBaseShare),
    ).length === 0;
    const sameApps = JSON.stringify(incoming.enabledApps) === JSON.stringify(currentBaseDraft?.enabledApps);
    const sameGrants = shareUserGrantsFingerprint(share) === shareUserGrantsFingerprint(currentBaseShare);
    if (sameRevision && sameFingerprint && sameApps && sameGrants) {
      setBaseShare(share);
      return;
    }
    const dirty = Boolean(
      currentDraft &&
        currentBaseDraft &&
        shareEditPatchFingerprint(buildShareEditPatch(currentDraft, currentBaseShare)) !==
          shareEditPatchFingerprint(buildShareEditPatch(currentBaseDraft, currentBaseShare)),
    );
    if (!dirty) {
      setBaseShare(share);
      setBaseDraft(incoming);
      applyDraft(incoming);
      setRemoteRefreshPending(false);
      setNotice("");
      return;
    }
    setRemoteRefreshPending(true);
  }, [applyDraft, share, retry.refreshing]);

  const onDraftChange = React.useCallback(
    (updater: (current: ShareEditDraft) => ShareEditDraft) => {
      setDraft((current) => {
        if (!current) return current;
        return updater(current);
      });
    },
    [],
  );

  const onDescriptionChange = React.useCallback((value: string) => {
    setDraft((current) => (current ? { ...current, description: value } : current));
  }, []);

  const handleTokenUnlimited = React.useCallback((checked: boolean) => {
    onDraftChange((current) => {
      if (checked) {
        const parsed = millionsInputToTokens(current.tokenLimitInput);
        return {
          ...current,
          tokenLimitUnlimited: true,
          lastFiniteTokenLimit:
            parsed != null && parsed > 0 ? parsed : current.lastFiniteTokenLimit || DEFAULT_TOKEN_LIMIT,
          tokenLimitInput: "",
        };
      }
      return {
        ...current,
        tokenLimitUnlimited: false,
        tokenLimitInput: tokensToMillionsInput(current.lastFiniteTokenLimit || DEFAULT_TOKEN_LIMIT),
      };
    });
  }, [onDraftChange]);

  const handleParallelUnlimited = React.useCallback((checked: boolean) => {
    onDraftChange((current) => {
      if (checked) {
        const parsed = Number.parseInt(current.parallelLimitInput, 10);
        return {
          ...current,
          parallelLimitUnlimited: true,
          lastFiniteParallelLimit:
            Number.isFinite(parsed) && parsed > 0
              ? parsed
              : current.lastFiniteParallelLimit || DEFAULT_PARALLEL_LIMIT,
          parallelLimitInput: String(UNLIMITED_PARALLEL_LIMIT),
        };
      }
      return {
        ...current,
        parallelLimitUnlimited: false,
        parallelLimitInput: String(current.lastFiniteParallelLimit || DEFAULT_PARALLEL_LIMIT),
      };
    });
  }, [onDraftChange]);

  if (!liveShare || !draft || !baseDraft) return null;

  const descriptionLength = draft.description.trim().length;
  const descriptionInvalid = descriptionLength > 200;
  const tokenParsed = millionsInputToTokens(draft.tokenLimitInput);
  const tokenInvalid = !draft.tokenLimitUnlimited && (tokenParsed == null || tokenParsed <= 0);
  const parallelParsed = Number.parseInt(draft.parallelLimitInput, 10);
  const parallelInvalid =
    !draft.parallelLimitUnlimited && (!Number.isFinite(parallelParsed) || parallelParsed <= 0);
  const expiryInvalid = !draft.expiresPermanent && !draft.expiresAtInput.trim();
  const currentPatch = buildShareEditPatch(draft, baseShare || liveShare);
  const appApiInvalid = currentPatch.support !== undefined && !Object.values(currentPatch.support).some(Boolean);
  const formInvalid =
    descriptionInvalid ||
    tokenInvalid ||
    parallelInvalid ||
    expiryInvalid || appApiInvalid || retry.needsConversion || !!policies?.invalid;

  const basePatch = buildShareEditPatch(baseDraft, baseShare || liveShare);
  const settingsDirty = shareEditPatchFingerprint(currentPatch) !== shareEditPatchFingerprint(basePatch);
  const capabilityReviewNeeded = !!(baseShare || liveShare).grantCapabilityPolicy
    && needsGrantCapabilityReview(currentPatch, baseDraft.userGrants);
  const isDirty = settingsDirty || !!policies?.dirty;

  const resetDraft = () => {
    if (!baseDraft || busy) return;
    policies?.reset();
    retry.clearProjection();
    setSavedPolicyBundles([]);
    settingsAttempt.current = undefined;
    const latest = share ? buildShareEditDraft(share) : baseDraft;
    if (share) setBaseShare(share);
    setBaseDraft(latest);
    applyDraft(latest);
    setRemoteRefreshPending(false);
    setError("");
    setNotice("");
  };

  const save = async () => {
    if (!liveShare || savingRef.current || busy || retry.refreshing || locked || formInvalid || !isDirty) return;
    savingRef.current = true;
    const session = sessionRef.current;
    const auth = readAuthState();
    const stillCurrent = () => session === sessionRef.current && sameLoginContext(auth, readAuthState());
    const login = auth.loginEpoch ? loginContextKey(auth) : JSON.stringify([auth.accessToken, auth.refreshToken]);
    const revision = (baseShare || liveShare).configRevision;
    setBusy(true);
    setError("");
    setNotice("");
    let operationId: string | undefined;
    const apply = async () => {
      let attempt: SettingsAttempt | undefined;
      if (capabilityReviewNeeded) {
        const reviewed = await prepareGrantSettingsAttempt({
          previous: settingsAttempt.current, request: previewShareGrantCapabilities,
          shareId: liveShare.shareId, revision: revision ?? 0, patch: currentPatch, login, zh: locale.startsWith("zh"),
          confirm: grantConfirm.confirm,
        });
        if (!reviewed || !stillCurrent()) return;
        attempt = settingsAttempt.current = reviewed;
      }
      if (policies?.dirty) {
        await policies.save((bundles) => {
          if (session === sessionRef.current) setSavedPolicyBundles((previous) => Array.from(new Set([...previous, ...bundles])));
        });
        if (!stillCurrent()) return;
        if (!settingsDirty) {
          onClose();
          await onSaved({ appliedSynchronously: true }).catch(() => undefined);
          return;
        }
      }
      if (settingsDirty || capabilityReviewNeeded) {
        attempt ??= prepareSettingsAttempt({
          previous: settingsAttempt.current, shareId: liveShare.shareId, revision: revision ?? 0, patch: currentPatch, login,
        });
        settingsAttempt.current = attempt;
        operationId = attempt.operationId;
        const res = await updateShareSettings(
          liveShare.shareId,
          attempt.patch,
          revision,
          operationId,
          auth,
        );
        if (session !== sessionRef.current) return;
        settingsAttempt.current = undefined;
        if (res.valueQuotaStatuses) publishValueQuotaStatuses(liveShare.shareId, res.valueQuotaStatuses);
        if (!res.appliedSynchronously) {
          setPendingEdit({ id: res.edit.id, shareId: liveShare.shareId, auth });
          setNotice(t("dashboard.shareEditQueued"));
        }
        await onSaved({ appliedSynchronously: res.appliedSynchronously }).catch(() => undefined);
        if (res.appliedSynchronously && session === sessionRef.current) onClose();
      }
    };
    try {
      await saveAfterPolicyReview(
        policies?.review(baseDraft.enabledApps, draft.enabledApps),
        shareLimitNotice(liveShare, currentPatch, locale, translate),
        policyConfirm.confirm, stillCurrent, apply,
      );
    } catch (err) {
      if (session === sessionRef.current) {
        const outcomeUnknown = !(err instanceof ApiError) || err.status >= 500 || err.status === 408;
        if (!outcomeUnknown) settingsAttempt.current = undefined;
        let message = err instanceof Error && err.message === "GRANT_PREVIEW_EXPIRED" ? translate("dashboard.grantCapability.previewExpired") : err instanceof Error ? err.message : String(err);
        if (outcomeUnknown && operationId && sameLoginContext(auth, readAuthState())) {
          // The server may have stored the edit: let its receipt decide, with the form locked.
          setPendingEdit({ id: operationId, shareId: liveShare.shareId, auth, unconfirmed: true, error: message });
          setNotice(translate("dashboard.shareEditConfirming"));
          return;
        }
        const reason = isShareEditAbandoned(err) ? translate("dashboard.shareEditNotSaved", { error: message }) : message;
        setError(reason);
        await onSaved({ appliedSynchronously: false }).catch(() => undefined);
        if (!outcomeUnknown && stillCurrent()) retry.recover({ error: err, patch: currentPatch, baseRevision: revision });
      }
    } finally {
      if (session === sessionRef.current) {
        savingRef.current = false;
        setBusy(false);
      }
    }
  };

  return {
    liveShare,
    draft,
    shareApp,
    activeShareApps,
    busy: busy || retry.refreshing,
    locked,
    remoteRefreshPending,
    retryPreview: retry.projection,
    clearRetryPreview: retry.clearProjection,
    error,
    notice: [savedPolicyBundles.length > 0 && translate("dashboard.providerFilter.saved", { bundles: savedPolicyBundles.join(", ") }), notice].filter(Boolean).join(" "),
    descriptionLength,
    descriptionInvalid,
    tokenInvalid,
    parallelInvalid,
    expiryInvalid,
    appApiInvalid,
    formInvalid,
    settingsDirty,
    isDirty,
    setError,
    setNotice,
    onDescriptionChange,
    onDraftChange,
    resetDraft,
    save,
    handleTokenUnlimited,
    handleParallelUnlimited,
    confirmDialogs: <>{policyConfirm.dialog}{grantConfirm.dialog}</>,
  };
}

export function ShareEditFormBody({
  share,
  t,
  form,
}: {
  share: ShareView;
  t: TFn;
  form: ShareEditFormApi;
}) {
  const { draft, shareApp, liveShare, locked } = form;
  const { locale } = useLocaleText();
  const fieldsDisabled = locked || form.busy;
  const displayShare = liveShare || share;

  if (!shareApp) {
    return <><EmptyBlock>{t("dashboard.shareEditNoAppType")}</EmptyBlock><ShareProtection share={displayShare} /></>;
  }
  const defaultUserPolicy = {
    parallelLimit: draft.parallelLimitUnlimited
      ? undefined
      : Number.parseInt(draft.parallelLimitInput, 10),
    tokenLimit: draft.tokenLimitUnlimited
      ? undefined
      : millionsInputToTokens(draft.tokenLimitInput) ?? undefined,
    tokenPeriod: "lifetime" as const,
    expiresAt: draft.expiresPermanent
      ? undefined
      : new Date(draft.expiresAtInput).getTime(),
  };
  const tokenParsed = millionsInputToTokens(draft.tokenLimitInput);
  const parallelParsed = Number.parseInt(draft.parallelLimitInput, 10);
  const ceilingInvalid = form.tokenInvalid || form.parallelInvalid || form.expiryInvalid;
  const expiryDisplay = draft.expiresPermanent
    ? t("dashboard.userLimit.permanent")
    : formatDateTime(draft.expiresAtInput) || "—";
  const ceiling = (
    <ShareCeilingBar
      t={t}
      tokenDisplay={formatShareCeilingToken(tokenParsed, draft.tokenLimitUnlimited, t, locale)}
      parallelDisplay={formatShareCeilingParallel(parallelParsed, draft.parallelLimitUnlimited, t)}
      expiryDisplay={expiryDisplay}
      editable={!fieldsDisabled}
      invalid={ceilingInvalid}
    >
      <div className="grid gap-3 md:grid-cols-3">
        <FieldGroup label={t("dashboard.field.tokenLimit")} invalid={form.tokenInvalid}>
          <div className="grid gap-2">
            <Input
              type="text"
              inputMode="decimal"
              aria-label={t("dashboard.field.tokenLimit")}
              value={draft.tokenLimitInput}
              disabled={fieldsDisabled || draft.tokenLimitUnlimited}
              onChange={(event) => {
                const value = event.target.value;
                form.onDraftChange((current) => {
                  const parsed = millionsInputToTokens(value);
                  return {
                    ...current,
                    tokenLimitInput: value,
                    lastFiniteTokenLimit:
                      parsed != null && parsed > 0 ? parsed : current.lastFiniteTokenLimit,
                  };
                });
              }}
            />
            {!draft.tokenLimitUnlimited ? <TokenInputEcho value={draft.tokenLimitInput} /> : null}
            <Checkbox
              isSelected={draft.tokenLimitUnlimited}
              isDisabled={fieldsDisabled}
              onChange={(value: boolean) => form.handleTokenUnlimited(value)}
            >
              <Checkbox.Control>
                <Checkbox.Indicator />
              </Checkbox.Control>
              <Checkbox.Content>
                <span className="text-xs text-muted-foreground">{t("common.unlimited")}</span>
              </Checkbox.Content>
            </Checkbox>
          </div>
        </FieldGroup>

        <FieldGroup label={t("dashboard.field.parallelLimit")} invalid={form.parallelInvalid}>
          <div className="grid gap-2">
            <Input
              type="number"
              min={1}
              step={1}
              aria-label={t("dashboard.field.parallelLimit")}
              value={draft.parallelLimitInput}
              disabled={fieldsDisabled || draft.parallelLimitUnlimited}
              onChange={(event) => {
                const value = event.target.value;
                form.onDraftChange((current) => {
                  const parsed = Number.parseInt(value, 10);
                  return {
                    ...current,
                    parallelLimitInput: value,
                    lastFiniteParallelLimit:
                      Number.isFinite(parsed) && parsed > 0 ? parsed : current.lastFiniteParallelLimit,
                  };
                });
              }}
            />
            <Checkbox
              isSelected={draft.parallelLimitUnlimited}
              isDisabled={fieldsDisabled}
              onChange={(value: boolean) => form.handleParallelUnlimited(value)}
            >
              <Checkbox.Control>
                <Checkbox.Indicator />
              </Checkbox.Control>
              <Checkbox.Content>
                <span className="text-xs text-muted-foreground">{t("common.unlimited")}</span>
              </Checkbox.Content>
            </Checkbox>
          </div>
        </FieldGroup>

        <FieldGroup label={t("dashboard.field.expiresAt")} invalid={form.expiryInvalid}>
          <div className="grid gap-2">
            <Input
              type="datetime-local"
              aria-label={t("dashboard.field.expiresAt")}
              value={draft.expiresAtInput}
              disabled={fieldsDisabled || draft.expiresPermanent}
              onChange={(event) =>
                form.onDraftChange((current) => ({ ...current, expiresAtInput: event.target.value }))
              }
            />
            <Checkbox
              isSelected={draft.expiresPermanent}
              isDisabled={fieldsDisabled}
              onChange={(value: boolean) =>
                form.onDraftChange((current) => ({ ...current, expiresPermanent: value }))
              }
            >
              <Checkbox.Control>
                <Checkbox.Indicator />
              </Checkbox.Control>
              <Checkbox.Content>
                <span className="text-xs text-muted-foreground">{t("dashboard.permanent")}</span>
              </Checkbox.Content>
            </Checkbox>
          </div>
        </FieldGroup>
      </div>
    </ShareCeilingBar>
  );

  return (
    <>
      <ShareEditMarketFields
        t={t}
        share={displayShare}
        draft={draft}
        descriptionInvalid={form.descriptionInvalid}
        appApiInvalid={form.appApiInvalid}
        disabled={fieldsDisabled}
        blocksEditable={displayShare.canEditSettings !== false}
        onDescriptionChange={form.onDescriptionChange}
        onDraftChange={form.onDraftChange}
      />

      <ShareCatalogPanel share={share} editable />

      <ShareAccessQuotaSection
        t={t}
        access={
          <ShareAccessModeField
            t={t}
            freeAccess={draft.freeAccess}
            publicShareId={displayShare.freeAccess ? displayShare.shareId : undefined}
            disabled={fieldsDisabled}
            onChange={(freeAccess) => form.onDraftChange((current) => ({ ...current, freeAccess }))}
          />
        }
        ceiling={ceiling}
        users={
          <ShareProtection share={displayShare}>
          <ShareUserGrantsEditor grantCapabilities={displayShare.grantCapabilityPolicy} shareTokenLimit={draft.tokenLimitUnlimited ? -1 : millionsInputToTokens(draft.tokenLimitInput) ?? 0}
            shareParallelLimit={defaultUserPolicy.parallelLimit}
            value={draft.userGrants}
            ownerEmail={displayShare.ownerEmail || ""}
            defaultPolicy={defaultUserPolicy}
            supportedPeriods={displayShare.supportedUserTokenPeriods}
            t={t}
            disabled={fieldsDisabled}
            shareId={displayShare.shareId}
            configRevision={displayShare.configRevision}
            retryPreview={form.retryPreview}
            usageEdits={draft.userUsageEdits}
            valueUsageInitializations={draft.userValueUsageInitializations}
            onValueUsageInitializationsChange={(userValueUsageInitializations) =>
              form.onDraftChange((current) => ({ ...current, userValueUsageInitializations }))
            }
            savedGrants={displayShare.userGrants}
            onUsageEditsChange={(userUsageEdits) =>
              form.onDraftChange((current) => ({ ...current, userUsageEdits }))
            }
            onChange={(userGrants) => {
              form.clearRetryPreview();
              form.onDraftChange((current) => ({ ...current, capabilityConsent: undefined, userGrants }));
            }}
            freeAccess={draft.freeAccess}
          />
          </ShareProtection>
        }
      />
    </>
  );
}
