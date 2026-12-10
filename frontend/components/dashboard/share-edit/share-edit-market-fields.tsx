"use client";

import { Checkbox, Input } from "@heroui/react";
import * as React from "react";
import { isOfficialRuntime, type TFn } from "@/components/dashboard/share-dashboard-utils";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import type { ShareAppRuntimes, ShareUpstreamProvider, ShareView } from "@/lib/types";
import { boundProvider } from "@/lib/provider-request-filter";
import { SHARE_APP_LABELS, shareSelectableApps, type CoreShareApp } from "@/lib/share-app";
import { shareAppsUpgradeRequired, type ShareEditDraft } from "./share-edit-draft";
import { ShareEditSection } from "./share-edit-section";
import { ShareRequestedModelBlocksPanel } from "./share-requested-model-blocks-panel";
import { ShareProviderPolicies } from "./share-provider-policies";

function looksLikeEmail(value: string) {
  return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value.trim());
}

function providerHint(runtime?: ShareUpstreamProvider) {
  if (!runtime) return "";
  if (isOfficialRuntime(runtime)) return "Official";
  if (runtime.providerName?.trim()) return "";
  const hint = String(runtime.apiUrl || runtime.kind || "").trim();
  if (!hint || looksLikeEmail(hint)) return "";
  return hint;
}

function providerTitle(boundName?: string, runtime?: ShareUpstreamProvider) {
  return [boundName, runtime?.providerName, runtime?.kind, runtime?.providerType]
    .map((value) => value?.trim())
    .find((value) => value && !looksLikeEmail(value)) ?? "";
}

// Selected on the Share but not callable: the Client turned this App off on
// the Provider. Effective Apps = Share Apps ∩ Provider-available Apps.
function clientDisabledApp(share: ShareView, app: CoreShareApp) {
  if (share.configuredSupport?.[app] && share.support?.[app] === false) return true;
  const providers = share.appProviders?.[app] || [];
  const current = providers.find((provider) => provider.id === share.bindings?.[app]);
  return current?.enabled === false;
}

export type ShareEditMarketFieldsProps = {
  t: TFn;
  share: ShareView;
  draft: ShareEditDraft;
  descriptionInvalid: boolean;
  appApiInvalid: boolean;
  disabled?: boolean;
  blocksEditable?: boolean;
  onDescriptionChange: (value: string) => void;
  onDraftChange: (updater: (current: ShareEditDraft) => ShareEditDraft) => void;
};

export function ShareEditMarketFields({
  t,
  share,
  draft,
  descriptionInvalid,
  appApiInvalid,
  disabled,
  blocksEditable,
  onDescriptionChange,
  onDraftChange,
}: ShareEditMarketFieldsProps) {
  const appsUpgradeRequired = shareAppsUpgradeRequired(share);
  const selectableApps = shareSelectableApps(share);
  return (
    <>
      <div className="grid gap-1">
        <Input
          value={draft.description}
          maxLength={200}
          placeholder={t("dashboard.shareEdit.descriptionPlaceholder")}
          disabled={disabled}
          aria-invalid={descriptionInvalid}
          aria-label={t("dashboard.field.description")}
          onChange={(event) => onDescriptionChange(event.target.value)}
        />
        {descriptionInvalid ? (
          <span className="text-xs text-red-600">{t("dashboard.hint.maxChars")}</span>
        ) : null}
      </div>

      <ShareEditSection title={t("dashboard.shareEdit.section.market")}>
        <div className="grid grid-cols-3 gap-2">
          {selectableApps.map((app) => {
            const runtime = share.appRuntimes?.[app as keyof ShareAppRuntimes];
            const title = providerTitle(boundProvider(share, app)?.name, runtime);
            const hint = providerHint(runtime);
            const enabled = Boolean(draft.enabledApps[app]);
            const lastEnabled =
              enabled && !selectableApps.some((other) => other !== app && draft.enabledApps[other]);
            const disabledOnClient = enabled && clientDisabledApp(share, app);
            return (
              <Checkbox
                key={app}
                className={`w-full items-start rounded-xl border-0 px-3 py-2.5 shadow-none ${
                  enabled ? "bg-emerald-50 text-slate-900" : "bg-slate-50 text-slate-500"
                }`}
                isSelected={enabled}
                isDisabled={disabled || lastEnabled || appsUpgradeRequired}
                aria-label={t("dashboard.shareEdit.appApiToggle", { app: SHARE_APP_LABELS[app] })}
                onChange={(value: boolean) => {
                  onDraftChange((current) => {
                    if (!value && !selectableApps.some((other) => other !== app && current.enabledApps[other])) {
                      return current;
                    }
                    return {
                      ...current,
                      enabledApps: { ...current.enabledApps, [app]: value },
                    };
                  });
                }}
              >
                <Checkbox.Control className="mt-0.5">
                  <Checkbox.Indicator />
                </Checkbox.Control>
                <Checkbox.Content className="min-w-0 flex-1">
                  <div className="flex min-w-0 items-start gap-2">
                    <ShareAppLogo app={app} size={16} className={enabled ? undefined : "opacity-60"} />
                    <div className="min-w-0 flex-1">
                      <div className="flex min-w-0 flex-col gap-0.5">
                        <span className={`text-sm font-medium ${enabled ? "text-slate-900" : "text-slate-500"}`}>
                          {SHARE_APP_LABELS[app]} API
                        </span>
                        {title ? <span className="truncate text-xs text-slate-500">{title}</span> : null}
                        {disabledOnClient ? (
                          <span className="text-xs font-medium text-amber-700">
                            {t("dashboard.shareEdit.appDisabledOnClient")}
                          </span>
                        ) : null}
                      </div>
                      <div className={`mt-0.5 whitespace-normal break-all text-[11px] ${enabled ? "text-slate-500" : "text-slate-400"}`}>
                        {hint}
                      </div>
                    </div>
                  </div>
                </Checkbox.Content>
              </Checkbox>
            );
          })}
          {appApiInvalid ? (
            <span className="col-span-3 text-xs text-red-600">{t("dashboard.shareEdit.appApiRequired")}</span>
          ) : null}
          {appsUpgradeRequired ? (
            <span className="col-span-3 text-xs text-amber-700">{t("dashboard.shareEdit.appUpgradeRequired")}</span>
          ) : null}
        </div>
        <ShareProviderPolicies share={share} t={t} />
        <ShareRequestedModelBlocksPanel shareId={share.shareId} editable={Boolean(blocksEditable) && !disabled} t={t} />
      </ShareEditSection>
    </>
  );
}
