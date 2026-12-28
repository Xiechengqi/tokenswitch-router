import assert from "node:assert/strict";
import test from "node:test";

import {
  accountCycleEnded,
  accountLedgerStatus,
  accountRecoveryDisplay,
  accountPeriodOptions,
  accountResetBasisKey,
  accountResetBucketKey,
  accountResetErrorCode,
  accountResetErrorText,
  accountResetInUse,
  accountResetReasonKey,
  accountResetStatusKey,
} from "./account-reset-display";
import type { AccountQuotaCycle, ShareUserGrant } from "./types";

test("every Server status, reason and bucket maps to copy, unknown codes to a fallback", () => {
  assert.equal(accountResetStatusKey("initializing"), "dashboard.userLimit.accountReset.status.initializing");
  assert.equal(accountResetStatusKey("somethingNew"), "dashboard.userLimit.accountReset.status.unknown");
  assert.equal(accountResetStatusKey(undefined), "dashboard.userLimit.accountReset.status.unknown");
  assert.equal(accountResetReasonKey("history_incomplete"), "dashboard.userLimit.accountReset.reason.history_incomplete");
  assert.equal(accountResetReasonKey("cycle_expired"), "dashboard.userLimit.accountReset.reason.cycle_expired");
  assert.equal(accountResetReasonKey("QUOTA_LEDGER_CAPACITY_LIMIT"), "dashboard.userLimit.accountReset.reason.QUOTA_LEDGER_CAPACITY_LIMIT");
  assert.equal(accountResetReasonKey("NOT_A_CODE"), "dashboard.userLimit.accountReset.reason.unknown");
  assert.equal(accountResetBucketKey("shared_weekly"), "dashboard.userLimit.accountReset.bucket.shared_weekly");
  assert.equal(accountResetBucketKey("premium_monthly"), "dashboard.userLimit.accountReset.bucket.premium_monthly");
  assert.equal(accountResetBucketKey("monthly_pool"), "dashboard.userLimit.accountReset.bucket.unknown");
  assert.equal(accountResetReasonKey("non_recurring_package"), "dashboard.userLimit.accountReset.reason.non_recurring_package");
  assert.equal(accountResetBasisKey("derivedFromWindow"), "dashboard.userLimit.accountReset.basis.derivedFromWindow");
  assert.equal(accountResetBasisKey(undefined), null);
});

test("an account cycle error reads as copy whatever shape carries its code", () => {
  const t = (key: string) => `copy:${key}`;
  assert.equal(accountResetErrorText(new Error("ACCOUNT_RESET_NOT_READY"), t), "copy:dashboard.userLimit.accountReset.reason.ACCOUNT_RESET_NOT_READY");
  assert.equal(accountResetErrorText(new Error("history_incomplete"), t), "copy:dashboard.userLimit.accountReset.reason.history_incomplete");
  // "CODE: detail" from the preview endpoint.
  assert.equal(accountResetErrorText(new Error("ACCOUNT_RESET_UNSUPPORTED: upgrade tokenswitch-client"), t),
    "copy:dashboard.userLimit.accountReset.reason.ACCOUNT_RESET_UNSUPPORTED");
  // An ApiError keeps the code apart from an English sentence.
  const apiError = Object.assign(new Error("Share changed; reload and preview again"), { code: "QUOTA_CYCLE_CONFLICT" });
  assert.equal(accountResetErrorText(apiError, t), "copy:dashboard.userLimit.accountReset.reason.QUOTA_CYCLE_CONFLICT");
  // Unknown codes read as the generic copy, never as the raw code.
  assert.equal(accountResetErrorText(new Error("UNKNOWN_CODE"), t), "copy:dashboard.userLimit.accountReset.reason.unknown");
  // A message with no code passes through.
  assert.equal(accountResetErrorText(new Error("network failed"), t), "network failed");
  assert.equal(accountResetErrorCode(new Error("Failed: to fetch")), null);
});

test("a cycle has ended once its end is not in the future", () => {
  const cycle = { endsAtMs: 1_000 } as AccountQuotaCycle;
  assert.equal(accountCycleEnded(cycle, 999), false);
  assert.equal(accountCycleEnded(cycle, 1_000), true);
  assert.equal(accountCycleEnded({ endsAtMs: null } as AccountQuotaCycle, 5_000), false);
  assert.equal(accountCycleEnded(undefined, 5_000), false);
});

test("the account cycle is in use only through an active grant on it", () => {
  const grant = (tokenPeriod: ShareUserGrant["policy"]["tokenPeriod"], active = true) =>
    ({ email: "a@example.com", active, policy: { tokenPeriod } }) as ShareUserGrant;
  assert.equal(accountResetInUse([grant("lifetime")]), false);
  assert.equal(accountResetInUse([grant("accountReset", false)]), false);
  assert.equal(accountResetInUse([grant("lifetime"), grant("accountReset")]), true);
});

test("six advertised periods keep a supported account cycle visible without enabling a new policy", () => {
  const history = { support: "supported", syncStatus: "initializing", reason: "history_incomplete" } as const;
  const cycle = { endsAtMs: 2000 } as AccountQuotaCycle;
  const ready = { ...history, syncStatus: "ready" } as const;
  assert.deepEqual(accountPeriodOptions(false, { ...history, minimumContractVersion: 8 }, false, cycle, false, 1000), { visible: true, selectable: false });
  assert.equal(accountPeriodOptions(true, { ...ready, minimumContractVersion: 8 }, false, cycle, true, 1000).selectable, false);
  assert.equal(accountPeriodOptions(true, { ...ready, minimumContractVersion: 8 }, false, cycle, false, 1000).selectable, true);
  assert.equal(accountPeriodOptions(true, { ...ready, minimumContractVersion: 8 }, false, cycle, false, 2000).selectable, false);
  assert.equal(accountPeriodOptions(false, undefined, false, undefined, false, 1000).visible, false);
});

test("ledger distinguishes early legacy notices, growth, byte limits and capacity refusal", () => {
  const legacy = { capacityWarning: true, revisionCount: 465490, admissionLimit: 1000000, retentionPolicy: "retainAllExactRevisions" };
  assert.deepEqual(accountLedgerStatus(legacy, false), { level: "normal", percent: 46.5, days: null });
  assert.deepEqual(accountLedgerStatus({ ...legacy, level: "warning", estimatedDaysRemaining: 3.96 }, false),
    { level: "warning", percent: 46.5, days: 4 });
  assert.equal(accountLedgerStatus({ ...legacy, hotBytes: 100, hotByteLimit: 100 }, false)?.level, "limited");
  assert.equal(accountLedgerStatus(legacy, true)?.level, "limited");
  assert.equal(accountLedgerStatus(undefined, false), null);
});

test("recovery separates blocked grants from incident count and shows only validated offline references", () => {
  const legacy = { status: "needsReview", count: 1, cause: "write" } as const;
  assert.equal(accountRecoveryDisplay(undefined), null);
  assert.equal(accountRecoveryDisplay(legacy)?.impact, null);
  const issue = { ...legacy, checkReason: "valueEvidence", requestRef: "request_0123456789abcdef",
    blockedUserCount: 1, ownerBlocked: true, offlinePreview: true };
  assert.equal(accountRecoveryDisplay(issue)?.impact, "owner");
  assert.equal(accountRecoveryDisplay(issue)?.preview, "tokenswitch-client config repair-share-usage --request-ref request_0123456789abcdef");
  assert.equal(accountRecoveryDisplay({ ...issue, blockedUserCount: 4 })?.impact, "withOwner");
  assert.equal(accountRecoveryDisplay({ ...issue, ownerBlocked: false })?.impact, "users");
  assert.equal(accountRecoveryDisplay({ ...issue, ownerBlocked: false, blockedUserCount: 0 })?.impact, "none");
  assert.equal(accountRecoveryDisplay({ ...issue, blockedUserCount: -1 })?.impact, null);
  assert.equal(accountRecoveryDisplay({ ...issue, count: 2 })?.ref, null);
  assert.equal(accountRecoveryDisplay({ ...issue, checkReason: "other" })?.reason, undefined);
  for (const override of [{cause:"conflict"}, {offlinePreview:false}, {ownerBlocked:false}, {count:2},
    {checkReason:"verification"}, {requestRef:"request_0123456789abcdef --apply x"}, {requestRef:"raw-id"}]) {
    assert.equal(accountRecoveryDisplay({ ...issue, ...override })?.preview, null);
  }
});
