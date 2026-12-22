"use client";

import * as React from "react";
import { Button, Switch } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useLoginContextKey } from "@/lib/use-login-context";
import { OPERATION_LABELS, type ShareOperation } from "@/lib/share-capabilities";
import type { CodexBilling, GrantCapabilityRequest, GrantCapabilityPreview } from "@/lib/share-grant-capabilities";

type BillingStatus = CodexBilling["status"];

/** Each billing status once, with the apps and entry points it affects. */
function billingIssues(billing: readonly CodexBilling[]) {
  const issues = new Map<BillingStatus, { apps: Set<string>; count: number }>();
  const add = (status: BillingStatus, app: string) => {
    const issue = issues.get(status) ?? { apps: new Set<string>(), count: 0 };
    issue.apps.add(app);
    issue.count += 1;
    issues.set(status, issue);
  };
  for (const entry of billing) {
    const failing = entry.imagePrices?.filter(check => check.status !== "ready") ?? [];
    if (failing.length) failing.forEach(check => add(check.status, entry.app));
    else if (entry.status !== "ready") add(entry.status, entry.app);
  }
  return issues;
}

/**
 * One line per billing status instead of one per app, entry point, model and
 * size. The per-entry list and binding IDs stay behind "Details".
 */
function CodexBillingSummary({ billing, zh }: { billing: readonly CodexBilling[]; zh: boolean }) {
  const { t } = useLocaleText();
  const issues = billingIssues(billing);
  const bounded = billing.some(entry => entry.boundedDefaults && entry.status === "ready");
  const missingStore = billing.some(entry => entry.storeScope && entry.status === "price");
  const separator = zh ? "、" : ", ";
  const surface = (value: string) => value === "images" ? t("dashboard.images.direct")
    : value === "images-bridge" ? t("dashboard.images.bridge") : `${t("dashboard.images.chat")} ${value.toUpperCase()}`;
  return (
    <div className="grid gap-0.5 break-words text-xs text-muted-foreground">
      {bounded && <p>{t("dashboard.grantMedia.billing.bounded")}</p>}
      {issues.size ? [...issues].map(([status, issue]) => <p key={status}>
        {missingStore && status === "price" ? t("dashboard.grantMedia.billing.index") : t(`dashboard.grantMedia.billing.${status}`)} · {t("dashboard.grantMedia.billing.affected", { apps: [...issue.apps].join(separator), count: issue.count })}
      </p>) : !bounded && <p>{t("dashboard.grantMedia.billing.ready")}</p>}
      <details>
        <summary className="cursor-pointer">{t("dashboard.grantMedia.billing.details")}</summary>
        <div className="mt-1 grid max-h-52 min-w-0 gap-1.5 overflow-auto border-l border-slate-300 pl-2">
          {billing.map(entry => {
            const groups = new Map<string, string[]>();
            for (const check of entry.imagePrices ?? []) {
              const key = `${surface(check.surface)} · ${check.model} · ${t(`dashboard.grantMedia.billing.${check.status}`)}`;
              groups.set(key, [...(groups.get(key) ?? []), check.variant]);
            }
            return <div key={entry.binding + entry.app} className="grid gap-0.5 break-all">
              <p className="font-medium text-foreground">{entry.app} · {t(`dashboard.grantMedia.billing.${entry.status}`)}{entry.routes.length ? ` · ${entry.routes.join(", ")}` : ""}</p>
              {[...groups].map(([key, variants]) => <p key={key}>{key} · {variants.join(", ")}</p>)}
              {entry.storeScope && <p>{t("dashboard.grantMedia.billing.scope")} <code className="select-all">{entry.storeScope}</code></p>}
              {entry.status !== "container" ? <p>{t("dashboard.grantMedia.billing.binding")} <code className="select-all">{entry.binding}</code></p> : null}
            </div>;
          })}
        </div>
      </details>
    </div>
  );
}

export function GrantCapabilityFields({
  shareId, revision, activePricingRevision, email, request, selected, reconfirm, quota, zh, disabled, onChange, onReconfirm,
}: {
  shareId?: string; revision?: number; email: string; request: GrantCapabilityRequest;
  activePricingRevision?: string | null;
  selected: readonly ShareOperation[]; reconfirm: readonly ShareOperation[];
  quota: "tokens" | "usd" | "unlimited"; zh: boolean; disabled?: boolean;
  onChange: (operations: ShareOperation[]) => void; onReconfirm: (operation: ShareOperation) => void;
}) {
  const { t } = useLocaleText();
  const login = useLoginContextKey();
  // The quota readiness poll sees a newly active tariff without a Share edit.
  const pricingKey = quota === "usd" ? activePricingRevision ?? "" : null;
  const key = shareId && revision != null && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)
    ? JSON.stringify([login, shareId, revision, email, pricingKey])
    : "";
  const [attempt, setAttempt] = React.useState(0);
  const [result, setResult] = React.useState<{ key: string; preview?: GrantCapabilityPreview }>();
  React.useEffect(() => {
    if (!key || !shareId || revision == null) return;
    const abort = new AbortController();
    const delay = setTimeout(() => {
      void request(shareId, { expectedConfigRevision: revision, subject: email, grantCapabilityEdits: {} }, abort.signal)
        .then(preview => { if (!abort.signal.aborted) setResult({ key, preview }); })
        .catch(() => { if (!abort.signal.aborted) setResult({ key }); });
    }, 180);
    return () => { clearTimeout(delay); abort.abort(); };
  }, [attempt, email, key, request, revision, shareId]);
  if (!key) return null;
  const current = result?.key === key ? result : undefined;
  const preview = current?.preview;
  const reportedRows = preview?.rows ?? [];
  const rows = [...reportedRows, ...selected.filter(operation => !reportedRows.some(row => row.operation === operation))
    .map(operation => ({ operation, selected: true, available: false, needsReconfirm: false, usdAvailable: undefined, codexBilling: undefined }))];
  if (preview?.ready && !preview.unavailable && rows.length === 0 && !selected.length) return null;
  const unavailable = !!current && (!preview?.ready || preview.unavailable);
  const recheck = () => { setResult(undefined); setAttempt(a => a + 1); };
  const needsPricingCheck = quota === "usd" && reportedRows.some(row => row.codexBilling?.some(
    entry => !entry.storeScope && (entry.status === "price" || entry.status === "verification"),
  ));
  return (
    <fieldset className="min-w-0 space-y-2 border-t border-border pt-3 sm:col-span-2">
      <legend className="pr-2 text-xs font-medium">{t("dashboard.grantMedia.title")}</legend>
      {!current && <p role="status" className="text-xs text-muted-foreground">{t("dashboard.grantMedia.loading")}</p>}
      {unavailable && <p role="status" className="text-xs">{t("dashboard.grantMedia.unavailable")}{" "}
        <button className="underline" type="button" onClick={recheck}>{t("common.retry")}</button>
      </p>}
      {!unavailable && needsPricingCheck && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          {activePricingRevision && <span>{t("dashboard.grantMedia.billing.recheckHint")}</span>}
          <Button type="button" size="sm" variant="outline" className="h-9" isDisabled={disabled} onPress={recheck}>
            {t("dashboard.userLimit.value.readiness.retry")}
          </Button>
        </div>
      )}
      {rows.map(row => {
        const available = (quota === "usd" ? row.usdAvailable : undefined) ?? row.available;
        const enabled = selected.includes(row.operation);
        const label = OPERATION_LABELS[row.operation][zh ? 0 : 1];
        return (
          <div key={row.operation} className="grid gap-1">
            <Switch aria-label={label} className="flex min-h-8 w-full items-center justify-between gap-4"
              isSelected={enabled} isDisabled={disabled || (!enabled && (!preview?.ready || unavailable || !available))}
              onChange={checked => onChange(checked ? [...selected, row.operation] : selected.filter(op => op !== row.operation))}>
              <Switch.Content><span className="text-sm">{label}</span></Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch>
            {quota === "usd" && row.codexBilling?.length ? <CodexBillingSummary billing={row.codexBilling} zh={zh} /> : null}
            {enabled && row.needsReconfirm && !unavailable && !reconfirm.includes(row.operation) && <button type="button"
              disabled={disabled} className="justify-self-start text-xs underline" onClick={() => onReconfirm(row.operation)}>
              {t("dashboard.grantMedia.reconfirm")}
            </button>}
            {current && enabled && !available && <p className="text-xs text-muted-foreground">{t("dashboard.grantMedia.remove")}</p>}
          </div>
        );
      })}
      {selected.length > 0 && quota !== "unlimited" && <p className="text-xs text-muted-foreground">
        {quota === "tokens" ? (t("dashboard.grantMedia.tokenHint"))
          : quota === "usd" ? (t("dashboard.grantMedia.usdHint")) : null}
      </p>}
    </fieldset>
  );
}
