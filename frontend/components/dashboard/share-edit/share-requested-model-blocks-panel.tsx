"use client";
import * as React from "react";
import { Button } from "@heroui/react";
import {
  getShareRequestedModelBlocks,
  previewLegacyModelFilter,
  replaceShareRequestedModelBlocks,
  type LegacyFilterPreview,
} from "@/lib/api";
import { SHARE_APP_LABELS, type CoreShareApp } from "@/lib/share-app";
import { requestFilterSummary } from "@/lib/provider-request-filter";
import type { ShareRequestedModelBlocks } from "@/lib/types";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import { ShareEditSubheading } from "./share-edit-section";

export function ShareRequestedModelBlocksPanel({
  shareId,
  editable,
  t,
}: {
  shareId: string;
  editable: boolean;
  t: TFn;
}) {
  const [policy, setPolicy] = React.useState<ShareRequestedModelBlocks>();
  const [preview, setPreview] = React.useState<LegacyFilterPreview>();
  const [remove, setRemove] = React.useState<{ app: CoreShareApp; model: string }>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const scope = React.useRef(shareId);
  scope.current = shareId;
  React.useEffect(() => {
    let current = true;
    setPolicy(undefined);
    setPreview(undefined);
    setRemove(undefined);
    setBusy(false);
    setError("");
    getShareRequestedModelBlocks(shareId)
      .then((value) => {
        if (current) setPolicy(value);
      })
      .catch((reason) => {
        if (current) setError(String(reason));
      });
    return () => {
      current = false;
    };
  }, [shareId]);
  async function run(task: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (e) {
      if (scope.current === shareId) {
        setError(e instanceof Error ? e.message : String(e));
        setPreview(undefined);
        setRemove(undefined);
        try {
          const latest = await getShareRequestedModelBlocks(shareId);
          if (scope.current === shareId) setPolicy(latest);
        } catch {}
      }
    } finally {
      if (scope.current === shareId) setBusy(false);
    }
  }
  function save() {
    if (!policy || (!remove && !preview?.ready)) return;
    const blocks = { ...policy.blockedModelsByApp };
    if (remove) blocks[remove.app] = blocks[remove.app]?.filter((id) => id !== remove.model) ?? [];
    void run(async () => {
      const updated = await replaceShareRequestedModelBlocks(
        shareId,
        policy.revision,
        blocks,
        preview ? { app: preview.app, token: preview.token } : undefined,
      );
      if (scope.current === shareId) {
        setPolicy(updated);
        setPreview(undefined);
        setRemove(undefined);
      }
    });
  }
  const rows = Object.entries(policy?.blockedModelsByApp ?? {}).filter(([, ids]) => ids?.length);
  if (!rows.length && !error) return null;
  return (
    <div className="grid gap-2 border-t border-slate-200 pt-3">
      <ShareEditSubheading hint={t("dashboard.requestedModelBlocks.hint")}>
        {t("dashboard.requestedModelBlocks.title")}
      </ShareEditSubheading>
      {error && (
        <p role="alert" className="text-sm text-danger">
          {error}
        </p>
      )}
      {rows.map(([app, ids]) => (
        <div key={app} className="flex flex-wrap items-center gap-2 text-sm">
          <strong>{SHARE_APP_LABELS[app as CoreShareApp]}</strong>
          {ids.map((id) =>
            editable ? (
              <Button
                key={id}
                size="sm"
                variant="secondary"
                isDisabled={busy}
                aria-label={t("dashboard.providerFilter.revoke", { model: id })}
                onPress={() => {
                  setRemove({ app: app as CoreShareApp, model: id });
                  setPreview(undefined);
                }}
              >
                {id} ×
              </Button>
            ) : (
              <span key={id} className="break-all">
                {id}
              </span>
            ),
          )}
          {editable && (
            <Button
              size="sm"
              variant="ghost"
              isDisabled={busy}
              onPress={() =>
                void run(async () => {
                  const current = await previewLegacyModelFilter(shareId, app);
                  if (scope.current === shareId) {
                    setRemove(undefined);
                    setPreview(current);
                  }
                })
              }
            >
              {t("dashboard.providerFilter.preview")}
            </Button>
          )}
        </div>
      ))}
      {preview && (
        <div className="grid gap-1 text-sm">
          <p>
            {t("dashboard.providerFilter.impact", {
              count: preview.affectedShares,
              apps: preview.apps.join(", ") || "—",
            })}
          </p>
          <p className="break-all">
            {t("dashboard.providerFilter.migrationModels", { models: preview.legacyModels.join(", ") })}
          </p>
          <p>
            {[
              preview.providerId,
              t(
                preview.scope === "global"
                  ? "dashboard.providerFilter.global"
                  : preview.scope === "per_app"
                    ? "dashboard.providerFilter.perApp"
                    : "dashboard.providerFilter.unknownScope",
              ),
              preview.policy?.mode === "single"
                ? preview.policy.upstreamModel
                : requestFilterSummary(preview.policy?.requestFilter, t),
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
          <p>{t(preview.ready ? "dashboard.providerFilter.ready" : "dashboard.providerFilter.pending")}</p>
        </div>
      )}
      {remove && <p className="text-sm">{t("dashboard.providerFilter.revoke", { model: remove.model })}</p>}
      {editable && (remove || preview) && (
        <div className="flex gap-2">
          {(remove || preview?.ready) && (
            <Button size="sm" isDisabled={busy} onPress={save}>
              {t(preview ? "dashboard.providerFilter.complete" : "common.delete")}
            </Button>
          )}
          <Button
            variant="ghost"
            size="sm"
            isDisabled={busy}
            onPress={() => {
              setRemove(undefined);
              setPreview(undefined);
            }}
          >
            {t("common.cancel")}
          </Button>
        </div>
      )}
    </div>
  );
}
