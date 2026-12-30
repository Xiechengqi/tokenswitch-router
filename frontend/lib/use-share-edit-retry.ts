"use client";

import * as React from "react";
import { accountResetErrorCode } from "./account-reset-display";
import { ApiError, type previewShareAccountReset } from "./api";
import type { MessageKey } from "./i18n";
import { quotaConversionNeeded } from "./share-value-quota";
import { rebaseShareDraft, type RetryDraft } from "./share-settings-retry";
import type { AccountQuotaCycle, AccountResetPreview, ShareSettingsPatch, ShareUserPolicy, ShareView } from "./types";

/** Run after the parent's Share refresh. Use the updated revision even when
 * the only change in the descriptor was a grant's revision. */
export function useShareEditRetry<T extends RetryDraft>(
  share: ShareView | null, base: T | null, draft: T | null, build: (share: ShareView) => T,
  preview: typeof previewShareAccountReset,
  apply: (latest: T, next: T) => void,
  setError: (message: string) => void, t: (key: MessageKey) => string,
) {
  const [failure, recover] = React.useState<{ error: unknown; patch?: ShareSettingsPatch; baseRevision?: number }>();
  const [reviewConversions, setReviewConversions] = React.useState<string[]>([]);
  const [projection, setProjection] = React.useState<AccountResetPreview>();
  const shareId = share?.shareId;
  const revision = share?.configRevision;
  const finish = React.useEffectEvent((conflict: boolean, result?: AccountResetPreview) => {
    if (!share || !base || !draft) return;
    const latest = build(share);
    const reported = failure?.error instanceof ApiError ? failure.error.details?.accountQuotaCycle as AccountQuotaCycle | undefined : undefined;
    const cycle = result?.accountQuotaCycle ?? reported;
    const merged = rebaseShareDraft(base, draft, latest, {
      cycle, conflict, configChanged: failure?.baseRevision != null && failure.baseRevision !== revision,
    });
    apply(latest, merged.draft);
    setProjection(result);
    setReviewConversions(merged.reviewConversions);
    if (conflict || merged.usageCleared || merged.reviewConversions.length) {
      setError([
        conflict && t(cycle ? "dashboard.shareCycleUpdated" : "dashboard.userLimit.accountReset.readFailed"),
        merged.usageCleared && t("dashboard.shareUsageReconfirm"),
        merged.reviewConversions.length > 0 && t("dashboard.shareConversionReconfirm"),
      ].filter(Boolean).join(" "));
    }
  });

  const savedLimit = React.useEffectEvent((email: string) => share?.userGrants?.[email]?.policy.tokenLimit);
  React.useEffect(() => {
    if (!failure || !shareId) return;
    let disposed = false;
    const conflict = accountResetErrorCode(failure.error) === "QUOTA_CYCLE_CONFLICT";
    const policies: Record<string, ShareUserPolicy> = {};
    for (const [email, edit] of Object.entries(failure.patch?.userGrantEdits ?? {})) {
      if (edit.policy?.tokenPeriod === "accountReset") policies[email] = edit.policy;
    }
    for (const [email, edit] of Object.entries(failure.patch?.userUsageEdits ?? {})) {
      if (edit.expectedAccountCycle || edit.period === "accountReset") {
        policies[email] ??= { tokenPeriod: "accountReset", tokenLimit: savedLimit(email) };
      }
    }
    const refresh = async () => {
      // An empty POST would request ledger recovery, outside this retry.
      const result = conflict && revision != null && Object.keys(policies).length
        ? await preview(shareId, revision, policies).catch(() => undefined) : undefined;
      if (disposed) return;
      finish(conflict, result?.shareId === shareId && result.configRevision === revision ? result : undefined);
      recover(undefined);
    };
    void refresh();
    return () => { disposed = true; };
  }, [failure, preview, shareId, revision]);

  const needsConversion = reviewConversions.some((email) => {
    const grant = draft?.userGrants[email];
    return grant?.active && !grant.quotaUnitConversion && quotaConversionNeeded(base?.userGrants[email], grant.policy);
  });
  return { recover, refreshing: !!failure, projection, needsConversion, clearProjection: () => setProjection(undefined) };
}
