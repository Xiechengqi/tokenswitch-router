"use client";
import { ShareCatalogPanel } from "../share-catalog-panel";
import {ShareProtection} from "./share-protection";

import * as React from "react";
import { activeUserLimitGrants, EmptyBlock, ShareUserLimitsView } from "@/components/dashboard/drawer-panels";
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
import { shareProviderSupportedApps, resolveShareCoreApp } from "@/lib/share-app";
import type { ShareView } from "@/lib/types";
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

export function ShareEditReadView({
  share,
  t,
}: {
  share: ShareView;
  t: TFn;
}) {
  const { locale } = useLocaleText();
  const boundApps = shareProviderSupportedApps(share);
  const shareApp = resolveShareCoreApp(share) ?? boundApps[0];

  const freeAccess = share.freeAccess;

  const tokenLimit = share.tokenLimit;
  const parallelLimit = share.parallelLimit;
  const tokenUnlimited = isUnlimitedTokenLimit(tokenLimit);
  const parallelUnlimited = isUnlimitedParallelLimit(parallelLimit);
  const limitGrants = React.useMemo(() => activeUserLimitGrants(share), [share]);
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
              <ShareUserLimitsView share={share} grants={limitGrants} t={t} />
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
