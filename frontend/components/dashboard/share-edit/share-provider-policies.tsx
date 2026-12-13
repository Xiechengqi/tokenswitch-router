"use client";

import * as React from "react";
import { Checkbox } from "@heroui/react";
import { AgentClientSupport } from "@/components/dashboard/agent-client-support";
import { shareCompatibilityApp } from "@/lib/agent-client-compatibility";
import { ShareAppLogo } from "@/components/dashboard/share-app-logo";
import { isOfficialRuntime, type TFn } from "@/components/dashboard/share-dashboard-utils";
import { SHARE_APP_LABELS, shareAppApiEnabled, shareSelectableApps, type CoreShareApp } from "@/lib/share-app";
import { requestFilterSummary, shareInterfaceGroups } from "@/lib/provider-request-filter";
import type { ShareView } from "@/lib/types";
import { shareAppsUpgradeRequired, type ShareEditDraft } from "./share-edit-draft";
import { PolicyEditorContext } from "./share-policy-editors";
import { SharePolicyFrame, type ShareInterfaceState } from "./share-policy-frame";

function displayName(...names: (string | undefined)[]) {
  return names.map((name) => name?.trim()).find((name) => name && !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(name));
}

export function ShareProviderPolicies({
  share,
  t,
  draft,
  disabled,
  onDraftChange,
}: {
  share: ShareView;
  t: TFn;
  draft?: ShareEditDraft;
  disabled?: boolean;
  onDraftChange?: (update: (current: ShareEditDraft) => ShareEditDraft) => void;
}) {
  const editor = React.useContext(PolicyEditorContext);
  const selectable = shareSelectableApps(share);
  const groups = shareInterfaceGroups(share, selectable);
  const locked = !draft || !share.canManage || disabled || shareAppsUpgradeRequired(share);
  const setEnabled = (app: CoreShareApp, enabled: boolean) => {
    if (locked || !selectable.includes(app)) return;
    onDraftChange?.((current) => {
      if (
        current.enabledApps[app] === enabled ||
        (!enabled && !selectable.some((other) => other !== app && current.enabledApps[other]))
      )
        return current;
      return { ...current, enabledApps: { ...current.enabledApps, [app]: enabled } };
    });
  };
  const sections = Array.from(groups, ([key, rows]) => {
    const bundle = rows[0].bound?.bundleId;
    const name = displayName(
      ...rows.map(({ bound, runtime }) => displayName(bound?.name, runtime?.providerName)),
      ...rows.map(({ runtime }) => displayName(runtime?.kind, runtime?.providerType)),
      bundle,
    );
    return { key, rows, bundle, name };
  });
  return (
    <div className="grid min-w-0 gap-4">
      {sections.map(({ key, rows, bundle, name }) => {
        const duplicateName = name && sections.some((section) => section.key !== key && section.name === name);
        const apps: ShareInterfaceState = {};
        const interfaces = rows.map((row) => {
          const { app, bound } = row;
          const enabled =
            draft?.enabledApps[app] ??
            (share.configuredSupport ? !!share.configuredSupport[app] : shareAppApiEnabled(share, app));
          const providerDisabled =
            bound?.enabled === false || (!!share.configuredSupport?.[app] && share.support?.[app] === false);
          const lastOpen =
            draft && enabled && !selectable.some((other) => other !== app && draft.enabledApps[other]);
          const appLocked = !!locked || !selectable.includes(app) || !!lastOpen;
          if (bound) apps[app] = { providerId: bound.id, enabled, locked: appLocked, providerDisabled };
          return { ...row, enabled, providerDisabled, appLocked };
        });
        const interfaceRows = (showPublishedPolicy: boolean) => (
          <div className="divide-y divide-slate-200">
            {interfaces.map(({ app, runtime, scope, source, policy, enabled, appLocked, providerDisabled }) => {
              const mode =
                policy?.mode === "single"
                  ? t("dashboard.connectDialog.test.policySingle", { model: policy.upstreamModel })
                  : policy?.mode === "passthrough"
                    ? requestFilterSummary(policy.requestFilter, t) || t("dashboard.providerFilter.allPassthrough")
                    : t("dashboard.providerFilter.unreported");
              const hint =
                runtime &&
                (isOfficialRuntime(runtime)
                  ? "Official"
                  : !runtime.providerName?.trim() && displayName(runtime.apiUrl, runtime.kind));
              return (
                <div key={app} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 py-2 text-sm">
                  <span className="inline-flex items-center gap-2 font-medium">
                    <ShareAppLogo app={app} size={16} />
                    {SHARE_APP_LABELS[app]} API
                  </span>
                  {showPublishedPolicy && (
                    <span className="min-w-0 break-all text-xs text-slate-600">
                      {[
                        scope === "global"
                          ? t("dashboard.providerFilter.global")
                          : scope === "per_app"
                            ? t("dashboard.providerFilter.perApp")
                            : policy && t("dashboard.providerFilter.unknownScope"),
                        source === "profile_fixed" ? t("dashboard.providerFilter.profileFixed") : undefined,
                        mode,
                        hint,
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                      {!bundle && share.bindings?.[app] && (
                        <span> · {t("dashboard.providerFilter.noBundle")}</span>
                      )}
                    </span>
                  )}
                  {draft && selectable.includes(app) ? (
                    <Checkbox
                      className="ml-auto"
                      aria-label={t("dashboard.shareEdit.appApiToggle", { app: SHARE_APP_LABELS[app] })}
                      isSelected={enabled}
                      isDisabled={appLocked}
                      onChange={(value) => setEnabled(app, value)}
                    >
                      <Checkbox.Control>
                        <Checkbox.Indicator />
                      </Checkbox.Control>
                      <Checkbox.Content>{t("dashboard.providerFilter.shareOpen")}</Checkbox.Content>
                    </Checkbox>
                  ) : (
                    <span className="ml-auto text-xs text-slate-600">
                      {share.configuredSupport
                        ? t(
                            enabled
                              ? "dashboard.providerFilter.shareOpen"
                              : "dashboard.providerFilter.shareClosed",
                          )
                        : t(
                            enabled
                              ? "dashboard.providerFilter.available"
                              : "dashboard.providerFilter.unavailableApi",
                          )}
                    </span>
                  )}
                  {enabled && providerDisabled && (
                    <span className="text-xs text-amber-700">{t("dashboard.shareEdit.appDisabledOnClient")}</span>
                  )}
                </div>
              );
            })}
          </div>
        );
        const published = (
          <>
            {interfaceRows(true)}
            {rows.some((row) => row.policy || row.scope) && (
              <span className="text-xs text-muted-foreground">{t("dashboard.providerFilter.lastPublished")}</span>
            )}
          </>
        );
        return (
          <section key={key} className="grid min-w-0 gap-1">
            {name && (
              <h4 className="break-all text-sm font-semibold">
                {name}
                {duplicateName && bundle !== name && displayName(bundle) && (
                  <small className="ml-2 font-normal text-slate-600">{bundle}</small>
                )}
              </h4>
            )}
            <AgentClientSupport apps={interfaces.map(({ app, enabled, providerDisabled }) =>
              shareCompatibilityApp(share, app, enabled, providerDisabled)
            )} />
            {editor && bundle && draft ? (
              <>
                <p className="text-xs text-slate-600">{t("dashboard.providerFilter.appliesTo")}</p>
                <SharePolicyFrame
                  key={JSON.stringify([editor.client.clientId, editor.client.url, editor.generation])}
                  shareId={share.shareId}
                  bundle={bundle}
                  summary={published}
                  legacyControls={interfaceRows(false)}
                  apps={apps}
                  onToggle={setEnabled}
                />
              </>
            ) : (
              <>
                {published}
                {share.canManage && !editor && bundle && (
                  <p className="text-xs text-slate-600">{t("dashboard.providerFilter.access")}</p>
                )}
              </>
            )}
          </section>
        );
      })}
    </div>
  );
}
