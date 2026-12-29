"use client";

import * as React from "react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { PolicyNotice } from "./share-policy-review";

export function usePolicyConfirm() {
  const { t } = useLocaleText();
  const [request, setRequest] = React.useState<{ notice: PolicyNotice; done?: (accepted: boolean) => void }>();
  const confirm = (notice: PolicyNotice) => new Promise<boolean>((done) => setRequest({ notice, done }));
  const finish = (accepted: boolean) => {
    if (!request?.done) return;
    request.done(accepted);
    setRequest({ notice: request.notice }); // Keep the text through the exit animation.
  };
  const notice = request?.notice;
  const dialog = notice && (
    <ConfirmAlertDialog
      open={!!request.done}
      tone="primary"
      title={<span className="[overflow-wrap:anywhere]">{notice.title}</span>}
      description={<div className="whitespace-pre-line [overflow-wrap:anywhere]">
        {[...notice.lines, ...notice.details].join("\n\n")}
      </div>}
      confirmLabel={t("dashboard.providerFilter.saveAnyway")}
      cancelLabel={t("dashboard.providerFilter.keepEditing")}
      onConfirm={() => finish(true)}
      onOpenChange={(open) => { if (!open) finish(false); }}
    />
  );
  return { confirm, dialog };
}
