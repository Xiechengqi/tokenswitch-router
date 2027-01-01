"use client";

import * as React from "react";
import { useSearchParams } from "next/navigation";
import { BarChart3, Loader2 } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { AccountInlineLoading, AccountSectionError, AccountSectionHeader } from "@/components/dashboard/account-section";
import {
  UsageModelTable,
  USAGE_PERIODS,
  UsageChips,
  UsageSourceTable,
  usageHeading,
  UsageTokenMixBar,
  UsageTotalsStrip,
  UsageTrendChart,
  UsageWaitBar,
} from "@/components/dashboard/account-usage-shared";
import { useUsageNavigation } from "./account-usage-navigation";
import { UsageDetailPage } from "./account-usage-detail";
import { UsageConversations } from "./account-usage-conversations";
import { ProviderUsagePeople } from "./provider-usage-people";
import { ProviderUsageInstallations } from "@/components/dashboard/provider-usage-installations";
import { UsageCardSettings } from "@/components/dashboard/usage-card-settings";
import { AccountModerationEvents } from "@/components/dashboard/account-moderation-events";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getMyUsageConsumer, getMyUsageProvider } from "@/lib/api";
import { useCachedResource } from "@/lib/cached-resource";
import { ACCOUNT_USAGE_VIEWS, accountUsageView, type AccountUsageView } from "@/lib/dashboard-nav";
import type { AccountUsageResponse, ProviderUsageResponse } from "@/lib/types";
import { replaceCurrentSearch } from "@/lib/url-search";
import { cn } from "@/lib/utils";

/**
 * Tokens the account used and tokens others used through it, one period for
 * both views. Each view and period is cached, so switching back is instant;
 * a period still loading keeps the last numbers on screen, dimmed.
 */
export function AccountUsagePage() {
  const { t, locale } = useLocaleText();
  const { session } = useAuth();
  const searchParams = useSearchParams();
  const [view, setViewState] = React.useState(() => accountUsageView(searchParams.get("view")));
  const navigation = useUsageNavigation(searchParams);
  const { open: openConversation, setPeriod } = navigation;
  const period = navigation.listPeriod ?? navigation.period;
  const actor = session?.user?.id || session?.user?.email || "";
  const key = actor && navigation.listPeriod ? `usage:${view}:${actor}:${period}` : null;
  const fetcher = React.useCallback(
    (): Promise<AccountUsageResponse | ProviderUsageResponse> =>
      view === "provider" ? getMyUsageProvider(period) : getMyUsageConsumer(period),
    [period, view],
  );
  const usage = useCachedResource(key, fetcher);
  const lastShown = React.useRef<{ actor: string; view: AccountUsageView; data: AccountUsageResponse | ProviderUsageResponse } | null>(null);
  if (usage.data) lastShown.current = { actor, view, data: usage.data };
  // Another period's numbers stand in only while this one loads, never after it failed.
  const shown = usage.data ?? (!usage.error && lastShown.current?.actor === actor && lastShown.current.view === view ? lastShown.current.data : undefined);
  const stale = !usage.data && !!shown;

  const setView = (next: AccountUsageView) => {
    setViewState(next);
    replaceCurrentSearch((params) => {
      params.set("view", next);
      params.delete("conversation");
    });
  };

  const list = (
    <div className="grid min-w-0 gap-6">
      <AccountSectionHeader
        icon={BarChart3}
        title={t("account.usage.title")}
        hint={t("account.usage.hint")}
        actions={(
          <>
            {usage.refreshing && shown ? (
              <span role="status" className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                <Loader2 className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" aria-hidden />
                {t("account.usage.refreshing")}
              </span>
            ) : null}
            <UsageChips options={USAGE_PERIODS} value={period} onChange={setPeriod}
              label={t("account.usage.periodLabel")} text={(item) => t(`account.usage.period.${item}`)} />
          </>
        )}
      />
      <UsageChips options={ACCOUNT_USAGE_VIEWS} value={view} onChange={setView}
        label={t("account.usage.view")} text={(item) => t(`account.usage.view.${item}`)} />

      {usage.error && !usage.refreshing ? (
        <AccountSectionError
          message={usage.error instanceof Error ? usage.error.message : String(usage.error)}
          onRetry={() => void usage.refresh()}
        />
      ) : null}

      {shown ? (
        <div className={cn("grid min-w-0 gap-6 transition-opacity", stale && "opacity-60")} aria-busy={stale}>
          <UsageTotalsStrip totals={shown} t={t} />
          <UsageTokenMixBar totals={shown} t={t} />
          {!("installations" in shown) && <UsageWaitBar wait={shown.wait} market={!!shown.tokenMarket?.totalTokens} t={t} locale={locale} />}
          <UsageTrendChart usage={shown} t={t} />
          {"installations" in shown ? (
            <>
              <ProviderUsagePeople key={shown.period} usage={shown} t={t} locale={locale} />
              <ProviderUsageInstallations installations={shown.installations} />
            </>
          ) : (
            <>
              {shown.wait && !stale && <UsageConversations actor={actor} period={period} usage={shown} select={openConversation} />}
              <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-models">
                <h3 id="usage-models" className={usageHeading}>{t("account.usage.models")}</h3>
                <UsageModelTable models={shown.models} emptyRequests={shown.emptyRequests} t={t} />
              </section>
              <UsageSourceTable usage={shown} t={t} />
            </>
          )}
        </div>
      ) : !usage.error || usage.refreshing ? <AccountInlineLoading label={t("account.usage.loading")} /> : null}

      {view === "consumer" ? <AccountModerationEvents /> : null}
      {view === "consumer" ? <UsageCardSettings /> : null}
    </div>
  );
  return (
    <>
      {navigation.id && <UsageDetailPage actor={actor} {...navigation} />}
      <div className="min-w-0" hidden={!!navigation.id}>{navigation.listPeriod && list}</div>
    </>
  );
}
