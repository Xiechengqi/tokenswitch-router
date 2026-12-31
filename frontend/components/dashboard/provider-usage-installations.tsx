"use client";

import * as React from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { formatUsageValue, usageHeading, UsageModelTable, UsageRow, UsageTable } from "@/components/dashboard/account-usage-shared";
import { shareDisplayName } from "@/lib/share-display-name";
import type { ProviderInstallationUsage, ProviderShareUsage, UsageCallerRow } from "@/lib/types";
import { compactTokens, formatNumber } from "@/lib/utils";

type Translate = ReturnType<typeof useLocaleText>["t"];

export function ProviderCallerRow({ row, t }: { row: UsageCallerRow; t: Translate }) {
  const label = row.kind === "tokenMarket"
    ? t("account.providerUsage.tokenMarket")
    : row.kind === "owner"
      ? t("account.providerUsage.owner", { email: row.email })
      : row.email || "-";
  return <UsageRow row={row} label={label} t={t} />;
}

function UsageToggle({ name, hint, data, open, toggle, t }: {
  name: string; hint?: string; data: ProviderShareUsage | ProviderInstallationUsage;
  open: boolean; toggle: () => void; t: Translate;
}) {
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <button type="button" aria-expanded={open} onClick={toggle}
      className="flex h-9 w-full min-w-0 items-center gap-2 rounded-lg px-2 text-left text-xs hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
      <Arrow className="size-3.5 shrink-0 text-slate-500" aria-hidden />
      <span title={name} className="min-w-0 flex-1 truncate font-semibold">{name}</span>
      {hint && <span className="hidden max-w-40 truncate text-slate-500 @2xl:inline">{hint}</span>}
      <span className="flex flex-col items-end whitespace-nowrap text-[11px] tabular-nums text-slate-600 @lg:flex-row @lg:gap-3 @lg:text-xs">
        {data.requests != null && <span>{formatNumber(data.requests)} {t("account.usage.requests")}</span>}
        <span>{compactTokens(data.totalTokens)} {t("account.usage.tokens")}</span>
      </span>
      <span className="whitespace-nowrap font-semibold tabular-nums">
        {formatUsageValue(data.usdMicros, data.unpriced) ?? (data.totalTokens ? t("account.usage.noPrice") : "—")}
      </span>
    </button>
  );
}

function ShareBlock({ share }: { share: ProviderShareUsage }) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const name = shareDisplayName(share, share.shareId);
  return (
    <div className="@container min-w-0 rounded-lg border border-slate-300">
      <UsageToggle name={name} hint={name !== share.shareId ? share.shareId : undefined} data={share}
        open={open} toggle={() => setOpen(!open)} t={t} />
      {open && (
        <div className="grid min-w-0 gap-2 border-t p-2 sm:p-3">
          <h4 className={usageHeading}>{t("account.usage.models")}</h4>
          <UsageModelTable models={share.models} t={t} />
          {!!share.callers?.length && (
            <UsageTable label={t("account.providerUsage.caller")} t={t}>
              {share.callers.map((row) => <ProviderCallerRow key={row.email} row={row} t={t} />)}
            </UsageTable>
          )}
        </div>
      )}
    </div>
  );
}

function InstallationBlock({ installation }: { installation: ProviderInstallationUsage }) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(true);
  return (
    <div className="@container grid min-w-0 gap-2 rounded-xl border border-border bg-card p-2 sm:p-3">
      <UsageToggle name={installation.label || installation.installationId}
        hint={`${installation.installationId} · ${installation.shares.length} ${t("account.providerUsage.shares")}`}
        data={installation} open={open} toggle={() => setOpen(!open)} t={t} />
      {open && installation.shares.map((share) => <ShareBlock key={share.shareId} share={share} />)}
    </div>
  );
}

export function ProviderUsageInstallations({ installations }: { installations: ProviderInstallationUsage[] }) {
  const { t } = useLocaleText();
  return (
    <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="usage-installations">
      <h3 id="usage-installations" className={usageHeading}>{t("account.providerUsage.installations")}</h3>
      {installations.length ? installations.map((installation) => (
        <InstallationBlock key={installation.installationId} installation={installation} />
      )) : (
        <p className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          {t("account.providerUsage.noInstallations")}
        </p>
      )}
    </section>
  );
}
