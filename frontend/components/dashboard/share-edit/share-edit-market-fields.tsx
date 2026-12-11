"use client";

import { Input } from "@heroui/react";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import type { ShareView } from "@/lib/types";
import { shareAppsUpgradeRequired, type ShareEditDraft } from "./share-edit-draft";
import { ShareEditSection } from "./share-edit-section";
import { ShareRequestedModelBlocksPanel } from "./share-requested-model-blocks-panel";
import { ShareProviderPolicies } from "./share-provider-policies";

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
        <ShareProviderPolicies share={share} t={t} draft={draft} disabled={disabled} onDraftChange={onDraftChange} />
        {appApiInvalid && <span className="text-xs text-red-600">{t("dashboard.shareEdit.appApiRequired")}</span>}
        {appsUpgradeRequired && <span className="text-xs text-amber-700">{t("dashboard.shareEdit.appUpgradeRequired")}</span>}
        <ShareRequestedModelBlocksPanel shareId={share.shareId} editable={Boolean(blocksEditable) && !disabled} t={t} />
      </ShareEditSection>
    </>
  );
}
