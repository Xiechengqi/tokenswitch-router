"use client";
import * as React from "react";
import { PolicyEditorContext } from "./share-policy-editors";
import { SharePolicyFrame } from "./share-policy-frame";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import { requestFilterSummary, sharePolicyGroups } from "@/lib/provider-request-filter";
import type { ShareView } from "@/lib/types";
import { ShareEditSubheading } from "./share-edit-section";

export function ShareProviderPolicies({ share, t }: { share: ShareView; t: TFn }) {
  const editor = React.useContext(PolicyEditorContext);
  const groups = sharePolicyGroups(share);
  if (!groups.length) return null;
  // One editor owns all Surfaces of a Bundle, including disabled ones.
  const sections = new Map<string, typeof groups>();
  for (const group of groups) {
    const key = group.bundle && editor ? JSON.stringify(["bundle", group.bundle]) : group.key;
    const section = sections.get(key);
    if (section) section.push(group);
    else sections.set(key, [group]);
  }
  return (
    <div className="grid gap-3 border-t border-slate-200 pt-3">
      <ShareEditSubheading>{t("dashboard.providerFilter.title")}</ShareEditSubheading>
      {share.canManage && !editor && groups.some(({ bundle }) => bundle) && (
        <p className="text-xs text-slate-600">{t("dashboard.providerFilter.access")}</p>
      )}
      {Array.from(sections, ([key, rows]) => {
        const bundle = rows[0].bundle;
        const summary = rows.map(({ key, apps, scope, source, policy }) => (
          <div key={key} className="grid gap-1 text-sm">
            <div className="flex flex-wrap items-center gap-x-2">
              <strong>{apps.map((app) => SHARE_APP_LABELS[app]).join(" / ")}</strong>
              <span>{t(scope === "global" ? "dashboard.providerFilter.global"
                : scope === "per_app" ? "dashboard.providerFilter.perApp" : "dashboard.providerFilter.unknownScope")}</span>
              {!bundle && <span>{t("dashboard.providerFilter.noBundle")}</span>}
              {source === "profile_fixed" && <span>{t("dashboard.providerFilter.profileFixed")}</span>}
            </div>
            <span className="break-all text-slate-700">
              {policy?.mode === "single"
                ? t("dashboard.connectDialog.test.policySingle", { model: policy.upstreamModel })
                : policy?.mode === "passthrough"
                  ? [t("dashboard.shareEdit.passthrough"), requestFilterSummary(policy.requestFilter, t)].filter(Boolean).join(" · ")
                  : t("dashboard.connectDialog.test.policyUnknown")}
            </span>
          </div>
        ));
        return editor && bundle ? (
          <div key={key} className="grid gap-2">
            <span className="text-xs text-slate-600">{t("dashboard.providerFilter.appliesTo", {
              apps: rows.flatMap((row) => row.apps).map((app) => SHARE_APP_LABELS[app]).join(" / "),
            })}</span>
            <SharePolicyFrame key={JSON.stringify([editor.client.clientId, editor.client.url, editor.generation])}
              shareId={share.shareId} bundle={bundle} summary={summary} />
          </div>
        ) : <div key={key}>{summary}</div>;
      })}
    </div>
  );
}
