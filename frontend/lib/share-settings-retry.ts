import { isRouterShareMarketManagedGrant, sharePolicyFingerprint, type ShareSettingsDraft } from "./share-settings";
import type { AccountQuotaCycle, ShareUserGrantMap } from "./types";

const WINDOW_TOLERANCE_MS = 60_000;

export function sameAccountWindow(a?: AccountQuotaCycle, b?: AccountQuotaCycle) {
  return !!a && !!b && a.streamIncarnation === b.streamIncarnation && a.sourceRef === b.sourceRef
    && a.sourceEpoch === b.sourceEpoch && a.bucketId === b.bucketId && a.cycleId === b.cycleId
    && Math.abs(a.startsAtMs - b.startsAtMs) <= WINDOW_TOLERANCE_MS
    && (a.endsAtMs == null || b.endsAtMs == null
      ? a.endsAtMs == null && b.endsAtMs == null
      : Math.abs(a.endsAtMs - b.endsAtMs) <= WINDOW_TOLERANCE_MS);
}

export function withLocalChanges<T extends object>(before: T, local: T, latest: T): T {
  const next = { ...latest };
  for (const key of Object.keys({ ...before, ...local }) as (keyof T)[]) {
    if (JSON.stringify(local[key]) !== JSON.stringify(before[key])) next[key] = local[key];
  }
  return next;
}

export type RetryDraft = Pick<ShareSettingsDraft, "userGrants" | "userUsageEdits" | "userValueUsageInitializations" | "capabilityConsent">;

/** Only after a definitive rejection. A pending operation must keep its original intent. */
export function rebaseShareDraft<T extends RetryDraft>(before: T, local: T, latest: T,
  { cycle, conflict, configChanged }: { cycle?: AccountQuotaCycle; conflict?: boolean; configChanged?: boolean } = {},
) {
  const next = withLocalChanges(before, local, latest);
  next.capabilityConsent = undefined;
  const grants: ShareUserGrantMap = { ...latest.userGrants };
  const edits = { ...local.userUsageEdits };
  const initializations = { ...local.userValueUsageInitializations };
  let usageCleared = false;
  const reviewConversions: string[] = [];
  for (const email of new Set([...Object.keys(before.userGrants), ...Object.keys(local.userGrants)])) {
    const base = before.userGrants[email];
    const saved = latest.userGrants[email];
    const draft = local.userGrants[email];
    // Never resurrect a concurrent revocation or overwrite a managed grant.
    if (isRouterShareMarketManagedGrant(saved) || isRouterShareMarketManagedGrant(base)
      || (base?.active && !saved?.active)) {
      delete edits[email];
      delete initializations[email];
      continue;
    }
    if (!draft) {
      delete grants[email];
      continue;
    }
    const policy = base && saved ? withLocalChanges(base.policy, draft.policy, saved.policy) : draft.policy;
    const grant = grants[email] = { ...(saved ?? draft), policy };
    if (!base || draft.active !== base.active) grant.active = draft.active;
    if (draft.reconfirmOperations) grant.reconfirmOperations = draft.reconfirmOperations;
    if (base?.pendingValueQuota && !draft.pendingValueQuota) grant.pendingValueQuota = undefined;
    const account = policy.tokenPeriod === "accountReset";
    const current = cycle ?? (conflict ? undefined : saved?.accountQuotaCycle ?? draft.accountQuotaCycle);
    const changed = account && (conflict || !!current) && !sameAccountWindow(draft.accountQuotaCycle, current);
    if (account) {
      grant.accountQuotaCycle = current;
      if (changed && !sameAccountWindow(saved?.accountQuotaCycle, current)) grant.usageQuota = undefined;
    }
    const edit = edits[email];
    if (edit) {
      if ((edit.expectedAccountCycle || edit.period === "accountReset" || account)
        && (!account || !sameAccountWindow(edit.expectedAccountCycle, current))) {
        delete edits[email];
        usageCleared = true;
      } else {
        edits[email] = { ...edit, expectedGrantRevision: saved?.revision,
          expectedAccountCycle: account ? current : undefined };
      }
    }
    if (changed && initializations[email]) {
      delete initializations[email];
      usageCleared = true;
    }
    // A signed calibration belongs to the policy and window shown in its preview.
    if (draft.quotaUnitConversion) {
      if (changed || configChanged || base?.revision !== saved?.revision
        || draft.quotaUnitConversionPolicy !== sharePolicyFingerprint(policy)) {
        grant.quotaUnitConversion = undefined;
        grant.quotaUnitConversionPolicy = undefined;
        reviewConversions.push(email);
      } else {
        grant.quotaUnitConversion = draft.quotaUnitConversion;
        grant.quotaUnitConversionPolicy = draft.quotaUnitConversionPolicy;
      }
    }
  }
  next.userGrants = grants;
  next.userUsageEdits = edits;
  next.userValueUsageInitializations = initializations;
  return { draft: next, usageCleared, reviewConversions };
}
