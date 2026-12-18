"use client";

import { Alert, Button, Input, Modal, TextArea, toast } from "@heroui/react";
import { Check, Copy } from "lucide-react";
import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useClientConsole } from "@/components/dashboard/client-console";
import { useDashboardData } from "@/components/dashboard/dashboard-data";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { buildClientUninstallCommand } from "@/lib/client-install";
import {
  ApiError, clearDashboardGetCache, clientLifecycleStatus, previewClientLifecycle, reservedClients,
  runClientLifecycle, type ClientLifecycleAction, type ClientLifecyclePlan, type ClientLifecycleResult,
} from "@/lib/api";

type Translate = ReturnType<typeof useLocaleText>["t"];

function failureMessage(t: Translate, error: unknown) {
  if (error instanceof ApiError && error.code === "client_rental_active") return t("lifecycle.blocked");
  if (error instanceof ApiError && error.message.includes("Upgrade it first")) return t("lifecycle.upgrade");
  return error instanceof Error ? error.message : String(error);
}

// The Client row may unmount immediately. The result belongs to the operation.
async function reportCleanup(t: Translate, target: string, initial: ClientLifecycleResult) {
  let result = initial;
  if (result.cleanup === "offline" || result.cleanup === "not_requested") return;
  if (result.cleanup === "accepted" || result.cleanup === "requested") {
    toast.info(t("lifecycle.cleaning", { target }));
    for (let i = 0; i < 45; i++) {
      await new Promise(resolve => window.setTimeout(resolve, 2000));
      try {
        result = await clientLifecycleStatus(initial.operationId);
        if (result.cleanup !== "requested" && result.cleanup !== "accepted") break;
      } catch (error) {
        if (error instanceof ApiError && [401, 403, 404].includes(error.status)) break;
      }
    }
  }
  if (result.cleanup === "completed") toast.success(t("lifecycle.done", { target }));
  else if (result.cleanup === "failed") toast.danger(t("lifecycle.failed", { target }));
  else toast.warning(t("lifecycle.unknown", { target }));
}

export function ClientLifecycleDialog({ id, label, action, close, removed }: {
  id: string; label?: string; action: ClientLifecycleAction; close: () => void; removed?: () => void;
}) {
  const { t } = useLocaleText();
  const { session } = useAuth();
  const { refresh } = useDashboardData();
  const { windows, closeConsole } = useClientConsole();
  const [plan, setPlan] = React.useState<ClientLifecyclePlan>();
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [reason, setReason] = React.useState("");
  const [confirmation, setConfirmation] = React.useState("");
  const [release, setRelease] = React.useState(false);
  const target = plan?.label || label || id;
  const delist = action === "delist";
  const locked = !plan || confirmation.trim() !== target || (plan.forced && !reason.trim());
  React.useEffect(() => {
    const ctrl = new AbortController();
    setPlan(undefined);
    setConfirmation("");
    setReason("");
    setError("");
    setRelease(false);
    previewClientLifecycle(id, action, ctrl.signal).then(value => {
      if (!ctrl.signal.aborted) setPlan(value);
    }).catch(e => { if (!ctrl.signal.aborted) setError(failureMessage(t, e)); });
    return () => ctrl.abort();
  }, [action, id, session?.user?.email, t]);

  async function submit() {
    if (busy || locked || !plan) return;
    setBusy(true);
    setError("");
    try {
      const result = await runClientLifecycle(id, action, plan, confirmation.trim(), reason.trim(), release);
      if (result.removal === "completed") {
        removed?.();
        toast.success(t("lifecycle.removed", { target }));
      }
      if (result.cleanup !== "failed") {
        for (const item of windows) if (item.clientId === id) closeConsole(item.id);
      }
      close();
      clearDashboardGetCache();
      void refresh();
      void reportCleanup(t, target, result);
    } catch (e) {
      setError(failureMessage(t, e));
    } finally {
      setBusy(false);
    }
  }

  return <ConfirmAlertDialog open tone="danger" busy={busy} confirmDisabled={locked}
    title={t(delist ? "lifecycle.delistTitle" : "lifecycle.uninstallTitle", { target })}
    description={plan ? t("lifecycle.impact", { shares: plan.shareCount, users: plan.userCount }) : error || t("lifecycle.check")}
    confirmLabel={t(delist ? "lifecycle.delist" : "lifecycle.uninstall")} cancelLabel={t("common.cancel")}
    onOpenChange={open => { if (!open && !busy) close(); }} onConfirm={() => void submit()}
    extra={plan && <div className="grid gap-3 leading-6">
      <Alert status="warning">{t(plan.forced ? "lifecycle.forced" : plan.cleanupLocal ? "lifecycle.deleteLocal" : "lifecycle.offline")}</Alert>
      {!plan.forced && !delist && <LocalUninstallCommand t={t} />}
      {plan.listed && <p>{t("lifecycle.listed")}</p>}
      {!delist && <label className="flex items-center gap-2 font-medium">
        <input type="checkbox" checked={release} disabled={busy} onChange={e => setRelease(e.target.checked)} />
        {t("lifecycle.release")}
      </label>}
      <p>{t(delist || release ? "lifecycle.effect" : "lifecycle.keep")}</p>
      {plan.forced && <label className="grid gap-1">
        {t("dashboard.clientShutdownReasonRequired")}
        <TextArea rows={2} maxLength={200} value={reason} disabled={busy} onChange={e => setReason(e.target.value)} />
      </label>}
      <label className="grid gap-1">
        {t("dashboard.clientShutdownConfirmPrompt", { target })}
        <Input autoComplete="off" autoCapitalize="none" spellCheck={false} placeholder={target}
          value={confirmation} disabled={busy} onChange={e => setConfirmation(e.target.value)} />
      </label>
      {error && <Alert status="danger">{error}</Alert>}
    </div>}
  />;
}

/** The remote uninstall leaves the service and binary; this command removes everything on the host. */
function LocalUninstallCommand({ t }: { t: Translate }) {
  const command = buildClientUninstallCommand();
  const [copied, setCopied] = React.useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  };
  return <div className="grid gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm">
    <p className="text-slate-600">{t("lifecycle.localCommand")}</p>
    <div className="flex min-w-0 items-center gap-2">
      <code className="min-w-0 flex-1 break-all font-mono text-xs text-slate-900">{command}</code>
      <Button size="sm" variant="outline" className="h-9 shrink-0 text-xs focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        onPress={() => void copy()}>
        {copied ? <Check className="h-4 w-4" aria-hidden /> : <Copy className="h-4 w-4" aria-hidden />}
        {t(copied ? "lifecycle.copied" : "lifecycle.copyCommand")}
      </Button>
    </div>
  </div>;
}

export function ReservedClientAddresses() {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const [items, setItems] = React.useState<Awaited<ReturnType<typeof reservedClients>>["items"]>();
  const [target, setTarget] = React.useState<string>();
  const [error, setError] = React.useState("");
  React.useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    setItems(undefined);
    setError("");
    reservedClients(controller.signal).then(res => {
      if (!controller.signal.aborted) setItems(res.items);
    }).catch(e => { if (!controller.signal.aborted) setError(failureMessage(t, e)); });
    return () => controller.abort();
  }, [open, t]);
  return <>
    <Button size="sm" variant="outline" className="shrink-0 text-xs" onPress={() => setOpen(true)}>{t("lifecycle.reserved")}</Button>
    <Modal.Backdrop isOpen={open} onOpenChange={setOpen}>
      <Modal.Container><Modal.Dialog>
        <Modal.CloseTrigger />
        <Modal.Header><Modal.Heading>{t("lifecycle.reserved")}</Modal.Heading></Modal.Header>
        <Modal.Body className="grid gap-3 text-sm">
          {error ? <Alert status="danger">{error}</Alert> : !items ? t("common.loading") : !items.length ? t("lifecycle.reservedEmpty") : <>
            <p>{t("lifecycle.reservedHelp")}</p>
            {items.map(row => <div key={row.id} className="flex items-center justify-between gap-2">
              <span className="break-all font-medium">{row.label}</span>
              <Button size="sm" variant="outline" className="shrink-0 text-rose-700" onPress={() => setTarget(row.id)}>{t("lifecycle.delist")}</Button>
            </div>)}
          </>}
        </Modal.Body>
      </Modal.Dialog></Modal.Container>
    </Modal.Backdrop>
    {target && <ClientLifecycleDialog id={target} action="delist" close={() => setTarget(undefined)}
      removed={() => setItems(rows => rows?.filter(row => row.id !== target))} />}
  </>;
}
