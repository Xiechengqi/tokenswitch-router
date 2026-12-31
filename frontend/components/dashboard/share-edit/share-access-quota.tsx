"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Globe2, Lock } from "lucide-react";
import { ChoiceCard } from "@/components/common/choice-card";
import { InfoHint } from "@/components/common/info-hint";
import { ShareFreeUsers } from "@/components/dashboard/share-free-users";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  accountCycleEnded,
  accountLedgerStatus,
  accountRecoveryDisplay,
  accountResetBasisKey,
  accountResetBucketKey,
  accountResetReasonKey,
  accountResetStatusKey,
} from "@/lib/account-reset-display";
import type { AccountQuotaCycle, AccountResetCapability, AccountResetPreview } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import { ShareEditSection, ShareEditSubheading } from "./share-edit-section";

/**
 * Private or public, as one radio choice. Read-only callers get the same two
 * words and the one line that explains the current mode.
 */
export function ShareAccessModeField({
  t,
  freeAccess,
  publicShareId,
  disabled,
  onChange,
}: {
  t: TFn;
  freeAccess: boolean;
  publicShareId?: string;
  disabled?: boolean;
  onChange?: (freeAccess: boolean) => void;
}) {
  const name = React.useId();
  const headingId = `${name}-heading`;
  if (!onChange) {
    return (
      <div className="grid gap-1">
        <ShareEditSubheading>{t("dashboard.access.title")}</ShareEditSubheading>
        <p className="text-sm text-foreground">
          <span className="font-medium">{t(freeAccess ? "dashboard.access.public" : "dashboard.access.private")}</span>
          <span className="text-muted-foreground">
            {" · "}
            {t(freeAccess ? "dashboard.access.publicHint" : "dashboard.access.privateHint")}
          </span>
        </p>
      </div>
    );
  }
  return (
    <div className="grid gap-2">
      <ShareEditSubheading id={headingId}>{t("dashboard.access.title")}</ShareEditSubheading>
      <div role="radiogroup" aria-labelledby={headingId} className="grid gap-2 sm:grid-cols-2">
        <ChoiceCard
          name={name}
          value="private"
          checked={!freeAccess}
          disabled={disabled}
          onChange={() => onChange(false)}
          icon={Lock}
          title={t("dashboard.access.private")}
          description={<>
            {t("dashboard.access.privateHint")}
            {publicShareId && !freeAccess && !disabled ? <ShareFreeUsers shareId={publicShareId} action="close" /> : null}
          </>}
          selectedLabel={t("dashboard.access.selected")}
        />
        <ChoiceCard
          name={name}
          value="public"
          checked={freeAccess}
          disabled={disabled}
          onChange={() => onChange(true)}
          icon={Globe2}
          title={t("dashboard.access.public")}
          description={t("dashboard.access.publicHint")}
          selectedLabel={t("dashboard.access.selected")}
        />
      </div>
    </div>
  );
}

/**
 * "Sharing & quotas" in one fixed order, outside in: who may call, the
 * Share-wide ceiling, then each user's quota inside it.
 */
export function ShareAccessQuotaSection({
  t,
  access,
  ceiling,
  users,
}: {
  t: TFn;
  access: React.ReactNode;
  ceiling: React.ReactNode;
  users: React.ReactNode;
}) {
  return (
    <ShareEditSection title={t("dashboard.shareEdit.section.access")}>
      <div className="grid grid-cols-[minmax(0,1fr)] gap-5 [&>*+*]:border-t [&>*+*]:border-border [&>*+*]:pt-5">
        {access}
        {ceiling}
        {users}
      </div>
    </ShareEditSection>
  );
}

/**
 * The account reset cycle in words. Raw Server codes never reach the page:
 * status, reason, bucket and basis read as copy; the code itself stays in the
 * detail tooltip for support. Times are local.
 */
export function AccountResetStatus({
  t,
  capability,
  cycle,
  ledgerHealth,
  diagnostics,
  readFailed,
  legacy,
  onRetry,
  onRecheck,
  checking,
}: {
  t: TFn;
  capability?: AccountResetCapability;
  cycle?: AccountQuotaCycle;
  ledgerHealth?: AccountResetPreview["ledgerHealth"];
  diagnostics?: AccountResetPreview["diagnostics"];
  readFailed?: boolean;
  legacy?: boolean;
  onRetry?: () => void;
  onRecheck?: () => void;
  checking?: boolean;
}) {
  const { locale } = useLocaleText();
  const [nowMs, setNowMs] = React.useState(() => Date.now());
  const endsAtMs = cycle?.endsAtMs;
  // Re-read the clock when the cycle ends, so an open dialog does not keep
  // calling an ended cycle ready.
  React.useEffect(() => {
    if (endsAtMs == null || endsAtMs <= nowMs) return;
    const timer = window.setTimeout(() => setNowMs(Date.now()), Math.min(endsAtMs - nowMs + 1_000, 2_000_000_000));
    return () => window.clearTimeout(timer);
  }, [endsAtMs, nowMs]);
  const ended = accountCycleEnded(cycle, nowMs);
  // An ended cycle is no longer ready, whatever an older Server still says;
  // a worse reported state (error, needs reconcile) is kept as reported.
  const recovery = readFailed ? undefined : diagnostics?.recovery;
  const review = accountRecoveryDisplay(recovery);
  const cycleStatus = diagnostics?.cycleSyncStatus ?? capability?.syncStatus;
  const status = ended && cycleStatus === "ready" ? "stale" : cycleStatus;
  const reason = (diagnostics?.cycleSyncStatus ? diagnostics.cycleReason : capability?.reason) ?? (ended ? "cycle_expired" : null);
  const legacyLedger = reason === "QUOTA_LEDGER_UNAVAILABLE";
  const cycleLabel = () => {
    if (legacyLedger) return t(cycle ? "dashboard.userLimit.accountReset.lastKnown" : "dashboard.userLimit.accountReset.cycleUnknown");
    if (diagnostics?.cycleSyncStatus && status === "ready") return t("dashboard.userLimit.accountReset.cycleConfirmed");
    if (diagnostics?.cycleSyncStatus && status === "initializing") return t("dashboard.userLimit.accountReset.cycleWaiting");
    return t(accountResetStatusKey(status));
  };
  const causes = ["store", "write", "conflict", "provenance", "counters", "projection", "conversion", "integrity"] as const;
  const cause = recovery?.count === 1 ? causes.find(key => key === recovery.cause) : undefined;
  const causeLabel = cause && t(`dashboard.userLimit.accountReset.cause.${cause}`);
  const manualOnly = recovery?.count === 1 && (cause === "store" || cause === "integrity" || cause === "provenance");
  // Checked again automatically and nobody is stopped: one quiet line is enough.
  const selfHealing = !manualOnly && !legacyLedger && recovery?.status === "recovering" && review?.impact === "none";
  const historyGap = !diagnostics?.ledgerError && capability?.reason === "QUOTA_HISTORY_INCOMPLETE"
    && !diagnostics?.pendingRequests && diagnostics?.coverageFromMs == null;
  const ready = status === "ready";
  const basisKey = accountResetBasisKey(cycle?.basis);
  const observed = diagnostics ? diagnostics.lastObservedAtMs : cycle?.observedAtMs;
  const health = readFailed ? undefined : ledgerHealth;
  const ledger = accountLedgerStatus(health, diagnostics?.capacityLimited);
  const number = new Intl.NumberFormat(locale, { maximumFractionDigits: 1 });
  const mib = (bytes: number) => number.format(bytes / 1048576);
  const details = [
    cycle ? t("dashboard.userLimit.accountReset.basis", { basis: basisKey ? t(basisKey) : cycle.basis }) : null,
    observed != null ? `${t("dashboard.userLimit.accountReset.observed")} ${formatDateTime(observed, locale)}` : null,
    reason && !legacyLedger ? `(${reason})` : null,
    t("dashboard.userLimit.accountReset.caveat"),
  ].filter(Boolean).join(" · ");

  return (
    <div className="grid gap-1 rounded-xl bg-muted/40 px-3 py-2.5 text-xs leading-relaxed">
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <span className="font-medium text-foreground">{t("dashboard.userLimit.accountReset.label")}</span>
        <span role="status" className={ready ? "text-success" : "text-warning"}>
          {cycleLabel()}
        </span>
        <InfoHint label={t("dashboard.userLimit.accountReset.details")} fitViewport>
          {details}
          {health && ledger && <span className="mt-2 grid gap-1 border-t border-input pt-2 tabular-nums">
            <span>{t("dashboard.userLimit.accountReset.ledgerOnline", {
              count: number.format(health.revisionCount), limit: number.format(health.admissionLimit),
            })}</span>
            {health.requestCount != null && health.archivedRevisions != null &&
              <span>{t("dashboard.userLimit.accountReset.ledgerRequests", {
                requests: number.format(health.requestCount), archived: number.format(health.archivedRevisions),
              })}</span>}
            {health.hotBytes != null && health.hotByteLimit != null && health.archivedBytes != null &&
              <span>{t("dashboard.userLimit.accountReset.ledgerStorage", {
                used: mib(health.hotBytes), limit: mib(health.hotByteLimit), archived: mib(health.archivedBytes),
              })}</span>}
            {health.revisionsLast24h != null && <span>{t("dashboard.userLimit.accountReset.ledgerGrowth", {
              count: number.format(health.revisionsLast24h),
            })}</span>}
            {ledger.level === "normal" && ledger.days != null &&
              <span>{t("dashboard.userLimit.accountReset.ledgerEta", { days: ledger.days })}</span>}
            <span>{t("dashboard.userLimit.accountReset.ledgerScope")}</span>
          </span>}
        </InfoHint>
      </div>
      {!ready && reason && !legacyLedger && !(ledger?.level === "limited" && reason === "QUOTA_LEDGER_CAPACITY_LIMIT") ? <p className="text-muted-foreground">{t(accountResetReasonKey(reason))}</p> : null}
      {legacy && <p>{t("dashboard.userLimit.accountReset.legacyDetails")}</p>}
      {readFailed && <div className="flex flex-wrap items-baseline gap-x-2">
        <p>{t("dashboard.userLimit.accountReset.readFailed")}
          {cycle && ` · ${t("dashboard.userLimit.accountReset.snapshotTime", { time: new Date(cycle.observedAtMs).toISOString() })}`}
        </p>
        {onRetry && <button type="button" className="font-medium underline" onClick={onRetry}>{t("common.retry")}</button>}
      </div>}
      {cycle && diagnostics?.coverageFromMs != null && diagnostics.coverageFromMs > cycle.startsAtMs
        ? <p>{t("dashboard.userLimit.accountReset.coverageGap", {start:new Date(cycle.startsAtMs).toISOString(), coverage:new Date(diagnostics.coverageFromMs).toISOString()})}</p> : null}
      {historyGap && reason !== capability?.reason && <p>{t(accountResetReasonKey(capability?.reason))}</p>}
      {diagnostics?.pendingRequests ? <p>{t("dashboard.userLimit.accountReset.pendingRequests", {count:diagnostics.pendingRequests})}</p> : null}
      {diagnostics?.boundaryNeedsReconcile ? <p>{t("dashboard.userLimit.accountReset.boundaryPending")}</p> : null}
      {cycle ? (
        <p className="tabular-nums text-muted-foreground">
          {t("dashboard.userLimit.accountReset.range", {
            bucket: t(accountResetBucketKey(cycle.bucketId)),
            start: formatDateTime(cycle.startsAtMs, locale),
            end: cycle.endsAtMs
              ? ended
                ? t("dashboard.userLimit.accountReset.ended", { time: formatDateTime(cycle.endsAtMs, locale) })
                : formatDateTime(cycle.endsAtMs, locale)
              : t("dashboard.userLimit.accountReset.noEnd"),
          })}
        </p>
      ) : null}
      {selfHealing && <p role="status" className="text-muted-foreground">{t("dashboard.userLimit.accountReset.selfHealing", { issues: recovery?.count ?? 1 })}</p>}
      {!readFailed && !selfHealing && (diagnostics?.ledgerError || legacyLedger) && (
        <div className="grid min-w-0 gap-1 rounded-lg bg-amber-50 px-3 py-2 text-amber-900">
          <div className="flex flex-wrap items-center gap-2">
            <div role="status" className="min-w-0 flex-1 basis-48">
              <p className="font-medium">{manualOnly ? causeLabel : recovery?.status === "recovering" ? t("dashboard.userLimit.accountReset.recovering")
                : recovery?.status === "needsReview" ? t(review?.impact === "none" ? "dashboard.userLimit.accountReset.needsReviewOnly"
                  : "dashboard.userLimit.accountReset.needsReview", { issues: recovery.count })
                  : t("dashboard.userLimit.accountReset.reason.QUOTA_LEDGER_UNAVAILABLE")}</p>
              {review?.impact && review.impact !== "none" && <p>{t(`dashboard.userLimit.accountReset.impact.${review.impact}`, { count: recovery?.blockedUserCount ?? 0 })}</p>}
              {review?.reason && <p>{t(`dashboard.userLimit.accountReset.check.${review.reason}`)}</p>}
            </div>
            {review && !manualOnly && onRecheck && <Button type="button" size="sm" variant="outline" className="h-9" isPending={checking} onPress={onRecheck}>
              {t("dashboard.userLimit.accountReset.recheck")}
            </Button>}
          </div>
          {review && recovery && (recovery.firstAtMs != null || review.ref || (!manualOnly && causeLabel)) && (
            <details className="min-w-0">
              <summary className="w-fit cursor-pointer rounded py-1 font-medium underline underline-offset-2 focus-visible:outline-2 focus-visible:outline-offset-[-2px]">
                {t("dashboard.userLimit.accountReset.recoveryDetails")}
              </summary>
              <div className="grid min-w-0 gap-1 border-t border-input pt-2 tabular-nums">
                {!manualOnly && causeLabel && <p>{causeLabel}</p>}
                {recovery.firstAtMs != null && <p>{t("dashboard.userLimit.accountReset.checkDetails", {
                  time: formatDateTime(recovery.firstAtMs, locale), attempts: recovery.attempts ?? 0,
                })}</p>}
                {(recovery.attempts ?? 0) > 0 && recovery.lastAtMs != null && <p>{t("dashboard.userLimit.accountReset.lastCheck", {
                  time: formatDateTime(recovery.lastAtMs, locale),
                })}</p>}
                {recovery.nextRetryAtMs != null && <p>{t("dashboard.userLimit.accountReset.nextCheck", {
                  time: formatDateTime(recovery.nextRetryAtMs, locale),
                })}</p>}
                {review.ref && <p className="break-all">{t("dashboard.userLimit.accountReset.requestRef", { ref: review.ref })}</p>}
                {!manualOnly && <p>{t("dashboard.userLimit.accountReset.reviewHint")}</p>}
                {review.preview && <>
                  <p>{t("dashboard.userLimit.accountReset.offlinePreview")}</p>
                  <code className="select-all break-all rounded border border-input bg-white p-2 text-foreground">{review.preview}</code>
                </>}
              </div>
            </details>
          )}
        </div>
      )}
      {!diagnostics?.ledgerError && !readFailed && status === "stale" && onRecheck && (
        <Button type="button" size="sm" variant="outline" className="h-9 justify-self-start" isPending={checking} onPress={onRecheck}>
          {t("dashboard.userLimit.accountReset.resync")}
        </Button>
      )}
      {ledger && ledger.level !== "normal" && <p role="status" className={
        ledger.level === "notice" ? "text-sky-900" : ledger.level === "warning" ? "text-amber-900" : "text-red-800"
      }>
        {ledger.level !== "limited" && <strong>{t(ledger.level === "notice" ? "dashboard.userLimit.accountReset.ledgerNotice"
          : ledger.level === "warning" ? "dashboard.userLimit.accountReset.ledgerWarning"
          : "dashboard.userLimit.accountReset.ledgerCritical")} · </strong>}
        {ledger.level === "limited"
          ? t("dashboard.userLimit.accountReset.reason.QUOTA_LEDGER_CAPACITY_LIMIT")
          : t("dashboard.userLimit.accountReset.capacityWarning", { percent: number.format(ledger.percent) })}
        {ledger.level !== "limited" && ledger.days != null &&
          <> · {t("dashboard.userLimit.accountReset.ledgerEta", { days: ledger.days })}</>}
        {health?.lowDiskSpace && <> · {t("dashboard.userLimit.accountReset.ledgerDisk")}</>}
      </p>}
    </div>
  );
}
