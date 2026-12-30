"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { dismissShareSettingsEdit } from "@/lib/api";
import { InfoHint } from "@/components/common/info-hint";
import type { TFn } from "@/components/dashboard/share-dashboard-utils";
import type { ShareEditView, ShareView } from "@/lib/types";

/** A block heading inside a section: one step below the section title. */
export function ShareEditSubheading({
  children,
  hint,
  id,
}: {
  children: React.ReactNode;
  hint?: string;
  id?: string;
}) {
  return (
    <div className="flex min-w-0 items-center gap-1">
      <h4 id={id} className="truncate text-[13px] font-semibold text-foreground">{children}</h4>
      {hint ? <ShareEditHint label={hint} /> : null}
    </div>
  );
}

export function ShareEditHint({ label }: { label: string }) {
  // Headings may be uppercase; keep the bubble in sentence case.
  return <InfoHint className="normal-case tracking-normal">{label}</InfoHint>;
}

export function ShareEditSection({
  title,
  hint,
  actions,
  children,
}: {
  title: string;
  hint?: string;
  actions?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4 rounded-2xl border border-border bg-card p-4 sm:p-5">
      <div className="flex min-w-0 items-center justify-between gap-2">
        <h3 className="flex min-w-0 items-center gap-2 text-sm font-semibold text-foreground">
          <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-accent" aria-hidden />
          <span className="truncate">{title}</span>
          {hint ? <ShareEditHint label={hint} /> : null}
        </h3>
        {actions}
      </div>
      {children}
    </section>
  );
}

export function shareEditPendingLabel(edit: ShareEditView, t: TFn) {
  if (edit.patch.managedGrant?.action === "upsert") {
    return t("dashboard.shareMarketGrantPending");
  }
  if (edit.patch.managedGrant?.action === "revoke") {
    return t("dashboard.shareMarketRevokePending");
  }
  return t("dashboard.pendingApply");
}

export function ShareEditStatusBanner({ share, t, refresh, dismiss = dismissShareSettingsEdit }: {
  share: ShareView;
  t: TFn;
  refresh: () => Promise<unknown>;
  dismiss?: (shareId: string, editId: string) => Promise<unknown>;
}) {
  const [busy, setBusy] = React.useState(false);
  const [failed, setFailed] = React.useState(false);
  const edit = share.activeEdit;
  if (!share.canManage || !edit) return null;
  if (edit.status === "pending") {
    return (
      <Alert status="warning" className="!text-slate-900">
        {shareEditPendingLabel(edit, t)}
      </Alert>
    );
  }
  if (edit.status === "rejected") {
    return (
      <Alert status="danger" className="!text-slate-900">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="min-w-0 flex-1 break-words">{edit.errorMessage || t("dashboard.applyFailedFallback")}</span>
          <Button type="button" size="sm" variant="primary" isDisabled={busy}
            className="h-9 shrink-0 border border-slate-300 bg-white focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            onPress={async () => {
              setBusy(true);
              setFailed(false);
              try {
                await dismiss(share.shareId, edit.id);
                await refresh();
              } catch {
                setFailed(true);
              } finally {
                setBusy(false);
              }
            }}>
            {t("dashboard.shareEditDismiss")}
          </Button>
          {failed ? <span role="alert">{t("dashboard.shareEditDismissFailed")}</span> : null}
        </div>
      </Alert>
    );
  }
  return null;
}

export function ReadOnlyChipList({ items }: { items: string[] }) {
  if (!items.length) {
    return <span className="text-muted-foreground">—</span>;
  }
  return (
    <div className="flex flex-wrap gap-1.5">
      {items.map((item) => (
        <span
          key={item}
          className="inline-flex max-w-full items-center rounded-full border border-primary/20 bg-primary/10 px-2.5 py-1 text-xs font-medium text-primary"
        >
          <span className="min-w-0 truncate">{item}</span>
        </span>
      ))}
    </div>
  );
}
