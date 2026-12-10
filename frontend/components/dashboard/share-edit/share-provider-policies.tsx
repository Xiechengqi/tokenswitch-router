"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import { requestFilterSummary, sharePolicyGroups } from "@/lib/provider-request-filter";
import type { ShareView } from "@/lib/types";
import { ShareEditSubheading } from "./share-edit-section";

export const EditProviderPolicy = React.createContext<((bundleId: string) => void) | undefined>(undefined);
export function ShareProviderPolicies({ share, t }: { share: ShareView; t: TFn }) {
  const editProvider = React.useContext(EditProviderPolicy);
  const groups = sharePolicyGroups(share);
  if (!groups.length) return null;
  return (
    <div className="grid gap-2 border-t border-slate-200 pt-3">
      <ShareEditSubheading>{t("dashboard.providerFilter.title")}</ShareEditSubheading>
      {groups.map(({ key, apps, bundle, scope, source, policy }) => (
        <div key={key} className="grid gap-1 text-sm">
          <div className="flex flex-wrap items-center gap-x-2">
            <strong>{apps.map((app) => SHARE_APP_LABELS[app]).join(" / ")}</strong>
            <span>
              {t(
                scope === "global"
                  ? "dashboard.providerFilter.global"
                  : scope === "per_app"
                    ? "dashboard.providerFilter.perApp"
                    : "dashboard.providerFilter.unknownScope",
              )}
            </span>
            {!bundle && <span>{t("dashboard.providerFilter.noBundle")}</span>}
            {source === "profile_fixed" && <span>{t("dashboard.providerFilter.profileFixed")}</span>}
            {editProvider && bundle && (
              <Button
                variant="ghost"
                size="sm"
                onPress={() => editProvider(bundle)}
              >
                {t("dashboard.providerFilter.editClient")}
              </Button>
            )}
          </div>
          <span className="break-all text-slate-700">
            {policy?.mode === "single"
              ? t("dashboard.connectDialog.test.policySingle", { model: policy.upstreamModel })
              : policy?.mode === "passthrough"
                ? [t("dashboard.shareEdit.passthrough"), requestFilterSummary(policy.requestFilter, t)]
                    .filter(Boolean)
                    .join(" · ")
                : t("dashboard.connectDialog.test.policyUnknown")}
          </span>
        </div>
      ))}
    </div>
  );
}
