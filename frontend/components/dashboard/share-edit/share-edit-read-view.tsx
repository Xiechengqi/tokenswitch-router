"use client";
import { ShareCatalogPanel } from "../share-catalog-panel";
import {ShareProtection} from "./share-protection";

import { useAuth } from "@/components/auth/auth-provider";
import { useShareValueQuotaSnapshot } from "@/lib/use-share-value-quota";
import * as React from "react";
import { EmptyBlock, ShareUserLimitsTable } from "@/components/dashboard/drawer-panels";
import {
  expiryTitle,
  isUnlimitedParallelLimit,
  isUnlimitedTokenLimit,
  type TFn,
} from "@/components/dashboard/share-dashboard-utils";
import {
  formatShareCeilingParallel,
  formatShareCeilingToken,
  ShareCeilingBar,
} from "./share-ceiling-bar";
import { getShareUserLimitStatus } from "@/lib/api";
import { useShareUserUsageBreakdown } from "@/lib/use-share-user-usage-breakdown";
import { shareProviderSupportedApps, resolveShareCoreApp } from "@/lib/share-app";
import type {
  ShareUserGrant,
  ShareUserLimitStatusRow,
  ShareView,
} from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import {
  ShareEditSection,
  ShareEditSubheading,
} from "./share-edit-section";
import { AccountResetStatus, ShareAccessModeField, ShareAccessQuotaSection } from "./share-access-quota";
import { accountResetInUse } from "@/lib/account-reset-display";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ShareRecentErrorsPanel } from "./share-recent-errors-panel";
import { ShareProviderPolicies } from "./share-provider-policies";
import { ShareRequestedModelBlocksPanel } from "./share-requested-model-blocks-panel";

function activeUserLimitGrants(share: ShareView): ShareUserGrant[] {
  return Object.values(share.userGrants || {})
    .filter((grant) => grant.active !== false)
    .sort((left, right) => {
      if (left.role === "owner") return -1;
      if (right.role === "owner") return 1;
      return left.email.localeCompare(right.email);
    });
}

export function ShareEditReadView({
  share,
  t,
}: {
  share: ShareView;
  t: TFn;
}) {
  const { locale } = useLocaleText();
  const { session } = useAuth();
  const manageQuota = !!share.canManage || !!session?.isAdmin;
  const quota = useShareValueQuotaSnapshot(share.shareId, manageQuota);
  const boundApps = shareProviderSupportedApps(share);
  const shareApp = resolveShareCoreApp(share) ?? boundApps[0];

  const freeAccess = share.freeAccess;

  const tokenLimit = share.tokenLimit;
  const parallelLimit = share.parallelLimit;
  const tokenUnlimited = isUnlimitedTokenLimit(tokenLimit);
  const parallelUnlimited = isUnlimitedParallelLimit(parallelLimit);
  const limitGrants = React.useMemo(() => activeUserLimitGrants(share), [share]);
  const {
    breakdown,
    breakdownRevision,
    onExpand,
    refresh: refreshBreakdown,
    errors: breakdownErrors,
    loaded: breakdownLoaded,
    priceCapabilities,
  } = useShareUserUsageBreakdown(share.shareId);
  const [limitRows, setLimitRows] = React.useState<ShareUserLimitStatusRow[] | null>(null);
  const [limitLoading, setLimitLoading] = React.useState(false);
  const [limitError, setLimitError] = React.useState("");
  const hasLimitRowsRef = React.useRef(false);

  React.useEffect(() => {
    hasLimitRowsRef.current = false;
    setLimitRows(null);
    setLimitError("");
    setLimitLoading(false);
  }, [share.shareId]);

  React.useEffect(() => {
    if (!shareApp) {
      setLimitRows(null);
      setLimitError("");
      setLimitLoading(false);
      hasLimitRowsRef.current = false;
      return;
    }
    let cancelled = false;
    const load = async () => {
      const silent = hasLimitRowsRef.current;
      if (!silent) setLimitLoading(true);
      try {
        const data = await getShareUserLimitStatus(share.shareId);
        if (cancelled) return;
        setLimitRows(data.rows || []);
        setLimitError("");
        hasLimitRowsRef.current = true;
      } catch (err) {
        if (cancelled) return;
        if (!silent) {
          setLimitRows(null);
          setLimitError(err instanceof Error ? err.message : String(err));
          hasLimitRowsRef.current = false;
        }
      } finally {
        if (!cancelled && !silent) setLimitLoading(false);
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 15_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [share.shareId, share.configRevision, shareApp]);

  const description = share.description?.trim() || "";

  return (
    <div className="grid grid-cols-[minmax(0,1fr)] gap-6">
      {description ? (
        <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-900">
          {description}
        </div>
      ) : null}

      <ShareEditSection title={t("dashboard.shareEdit.section.market")}>
        <ShareProviderPolicies share={share} t={t} />
        <ShareRequestedModelBlocksPanel shareId={share.shareId} editable={false} t={t} />
      </ShareEditSection>

      <ShareCatalogPanel share={share} />

      {shareApp ? (
        <ShareAccessQuotaSection
          t={t}
          access={<ShareAccessModeField t={t} freeAccess={Boolean(freeAccess)} />}
          ceiling={
            <ShareCeilingBar
              t={t}
              tokenDisplay={formatShareCeilingToken(tokenLimit, tokenUnlimited, t, locale)}
              parallelDisplay={formatShareCeilingParallel(parallelLimit, parallelUnlimited, t)}
              expiryDisplay={
                expiryTitle(share.expiresAt) === "∞"
                  ? t("dashboard.userLimit.permanent")
                  : formatDateTime(share.expiresAt, locale) || "—"
              }
            />
          }
          users={
            <ShareProtection share={share}>
            <div className="grid gap-3">
              <ShareEditSubheading hint={t("dashboard.userLimit.parallelScopeHint")}>
                {t("dashboard.userLimit.usersHeading")}
              </ShareEditSubheading>
              {freeAccess ? <p className="text-xs leading-relaxed text-muted-foreground">{t("dashboard.access.publicUsersNote")}</p> : null}
              {accountResetInUse(limitGrants) ? (
                <AccountResetStatus
                  t={t}
                  capability={limitGrants.find((grant) => grant.accountResetCapability)?.accountResetCapability}
                  cycle={limitGrants.find((grant) => grant.accountQuotaCycle)?.accountQuotaCycle}
                />
              ) : null}
              {limitRows?.length || limitGrants.length ? (
                <ShareUserLimitsTable
                  rows={limitRows || undefined}
                  grants={limitGrants}
                  valueQuotaStatuses={quota.items}
                  valueQuotaStale={quota.stale}
                  selfContainedValueQuota={!share.canManage}
                  t={t}
                  breakdown={breakdown}
                  breakdownRevision={breakdownRevision}
                  breakdownErrors={breakdownErrors}
                  breakdownLoaded={breakdownLoaded}
                  onExpand={onExpand}
                  onPriceSaved={refreshBreakdown}
                  modelPricing={{ shareId: share.shareId, capabilities: priceCapabilities, canManage: !!share.canManage }}
                />
              ) : limitLoading ? (
                <EmptyBlock>{t("dashboard.userLimit.loading")}</EmptyBlock>
              ) : limitError ? (
                <EmptyBlock>{limitError}</EmptyBlock>
              ) : (
                <EmptyBlock>{t("dashboard.userLimit.empty")}</EmptyBlock>
              )}
            </div>
            </ShareProtection>
          }
        />
      ) : (
        <><EmptyBlock>{t("dashboard.shareEditNoAppType")}</EmptyBlock><ShareProtection share={share} /></>
      )}
      <ShareRecentErrorsPanel shareId={share.shareId} t={t} />
    </div>
  );
}
