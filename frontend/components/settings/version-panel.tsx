"use client";

import dynamic from "next/dynamic";
import { Loader2, RefreshCw, Rocket, RotateCcw } from "lucide-react";
import { Alert, Button, Card, Chip } from "@heroui/react";
import * as React from "react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { useRouterUpgrade } from "./use-router-upgrade";
import { OffsiteBackupStatus } from "./offsite-backup";
import { DatabaseBackupStatus } from "./database-backup";
import { useDatabaseBackup } from "./use-database-backup";
import { LatestBinaryError } from "./latest-binary-error";
import { rollbackRefusal, rollbackStatus } from "./rollback-status";
import { UpgradeProgressPanel } from "./upgrade-progress-panel";
import { RouterUpgradeDialog } from "./router-upgrade-dialog";
import { ApiError, getVersion, restartService, rollbackService } from "@/lib/api";
import type { VersionResponse } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";

const OffsiteDialog = dynamic(() => import("./offsite-backup-dialog"), { ssr: false });

function formatUptime(secs: number) {
  if (!secs || secs < 0) return "--";
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const minutes = Math.floor((secs % 3600) / 60);
  return [days ? `${days}d` : "", hours || days ? `${hours}h` : "", `${minutes}m`].filter(Boolean).join(" ");
}

function formatBytes(bytes?: number | null) {
  if (!bytes) return "--";
  const mib = bytes / 1024 / 1024;
  return mib >= 1 ? `${mib.toFixed(1)} MiB` : `${(bytes / 1024).toFixed(1)} KiB`;
}

type ConfirmAction = "restart" | "upgrade" | "rollback" | "rollbackAgain";

export function VersionPanel({ isAdmin }: { isAdmin: boolean }) {
  const { locale, t } = useLocaleText();
  const [info, setInfo] = React.useState<VersionResponse | null>(null);
  const [rollbackError, setRollbackError] = React.useState("");
  const { session } = useAuth();
  const [revision, refresh] = React.useReducer((value: number) => value + 1, 0);
  const backup = useDatabaseBackup(isAdmin ? session?.user?.id : undefined, revision);
  const [editingBackup, setEditingBackup] = React.useState(false);
  const offsite = isAdmin && backup.local ? backup.data?.offsite : undefined;
  const previous = rollbackStatus(info, rollbackError, { locale, t }, backup.hasUpgrade);
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState<string | null>(null);
  const upgradeState = useRouterUpgrade(isAdmin, session?.user?.id || "", session?.user?.email || "");
  const serviceLocked = !!busy || upgradeState.locked;
  const canRollback = isAdmin && previous.enabled && !serviceLocked;
  const [serviceNotice, setServiceNotice] = React.useState("");
  const completedTask = React.useRef("");
  const [confirmAction, setConfirmAction] = React.useState<ConfirmAction | null>(null);

  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let timer: number | undefined;
    setInfo(current => current && { ...current, rollback: undefined });
    setRollbackError("");
    async function load(retry: boolean) {
      try {
        const next = await getVersion(signal);
        if (signal.aborted) return;
        setInfo(next);
        setError("");
        // A slow check continues on the server. Older Routers omit the field
        // forever, so only retry once per refresh.
        if (isAdmin && retry && !next.rollback) {
          timer = window.setTimeout(() => void load(false), 3000);
        }
      } catch (err) {
        if (!signal.aborted) setError(err instanceof Error ? err.message : String(err));
      }
    }
    void load(true);
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [isAdmin, session?.user?.id, revision]);

  async function restart() {
    setConfirmAction(null);
    setBusy("restart");
    setError("");
    try {
      await restartService();
      setServiceNotice(t("version.restartScheduledHealth"));
      pollHealthAndReload().catch(console.error);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(null);
    }
  }

  async function rollback() {
    if (!canRollback) return;
    setConfirmAction(null);
    setBusy("rollback");
    setError("");
    try {
      await rollbackService();
      setServiceNotice(t("version.restartScheduledHealth"));
      pollHealthAndReload().catch(console.error);
    } catch (err) {
      const state = rollbackRefusal(err instanceof ApiError ? err.code : undefined);
      const message = err instanceof Error ? err.message : String(err);
      if (state) {
        setInfo(current => current && { ...current, rollback: { state } });
        setRollbackError(message);
      } else {
        setError(message);
      }
      setBusy(null);
    }
  }

  function confirmCurrentAction() {
    if (confirmAction === "restart") {
      restart().catch(console.error);
      return;
    }
    if (confirmAction === "rollback") {
      setConfirmAction("rollbackAgain");
      return;
    }
    if (confirmAction === "rollbackAgain") {
      rollback().catch(console.error);
    }
  }

  const confirmCopy = (() => {
    switch (confirmAction) {
      case "restart":
        return {
          title: t("common.restart"),
          description: t("version.confirmRestart"),
          confirmLabel: t("common.restart"),
          tone: "primary" as const,
        };
      case "rollback":
        return {
          title: t("common.rollback"),
          description: <span className="wrap-anywhere">{previous.confirmation}</span>,
          confirmLabel: t("common.rollback"),
          tone: "warning" as const,
        };
      case "rollbackAgain":
        return {
          title: t("common.rollback"),
          description: t("version.confirmRollbackAgain"),
          confirmLabel: t("common.rollback"),
          tone: "warning" as const,
        };
      default:
        return null;
    }
  })();

  React.useEffect(() => {
    const task = upgradeState.task;
    if (task && !["success", "failed", "cancelled", "interrupted"].includes(task.status)) setConfirmAction(null);
    if (task?.status === "success" && task.restartConfirmed && completedTask.current !== task.taskId) {
      completedTask.current = task.taskId;
      refresh();
    }
  }, [upgradeState.task, refresh]);

  return (
    <div className="grid min-w-0 gap-4">
      <Card className="rounded-lg">
        <Card.Header className="flex-row items-start justify-between gap-4 space-y-0">
          <div>
            <Card.Title>{t("settings.version")}</Card.Title>
            <Card.Description>{t("version.description")}</Card.Description>
          </div>
          <Button variant="outline" isIconOnly isDisabled={busy === "rollback"} onClick={() => { refresh(); upgradeState.retry(); }} aria-label={t("version.refresh")}>
            <RefreshCw className="h-4 w-4" />
          </Button>
        </Card.Header>
        <Card.Content className="grid gap-4">
          {error ? <Alert status="danger" className="!text-slate-900">{error}</Alert> : null}
          {serviceNotice ? <p role="status" className="text-sm text-muted-foreground">{serviceNotice}</p> : null}
          {upgradeState.unavailable && !upgradeState.task ? <Alert status="warning">
            <div><p>{t("version.upgradeStatusUnavailable")}</p>
              {upgradeState.statusError ? <p className="mt-1 text-xs [overflow-wrap:anywhere]">{upgradeState.statusError}</p> : null}
            </div>
          </Alert> : null}
          {upgradeState.actionError && !upgradeState.visible ? <Alert status="danger">{upgradeState.actionError}</Alert> : null}
          {upgradeState.task?.persistenceError && !upgradeState.visible ? <Alert status="danger">{t("version.upgradePersistenceFailed")}</Alert> : null}
          <div className="grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2">
            <Info label={t("version.current")} value={`${info?.version || "--"} (${info?.commit || "--"})`} />
            <Info label={t("version.built")} value={formatDateTime(info?.buildTime)} />
            <Info label={t("version.uptime")} value={formatUptime(info?.uptimeSecs || 0)} />
            <Info label={t("version.service")} value={<Chip color={info?.service.active ? "success" : "default"} size="sm" variant={info?.service.active ? "soft" : "tertiary"}>{info?.service.manager || "--"} / {info?.service.activeState || (info?.service.active ? "active" : "inactive")}</Chip>} />
            <Info label={t("version.latestBinary")} value={!info ? t("version.unknown") : info.latest.available
              ? t("version.available", { size: formatBytes(info.latest.contentLength) })
              : <LatestBinaryError error={info.latest.error} t={t} />} />
            <Info label={t("version.binaryPath")} value={isAdmin ? info?.binaryPath || "--" : t("version.adminOnly")} />
            <Info label={t("common.rollback")} value={isAdmin ? previous.content : t("version.adminOnly")} />
            {isAdmin && (backup.visible || backup.error) ? (
              <Info label={t("version.backup.title")} value={
                <div className="grid min-w-0 grid-cols-1 gap-1">
                  {backup.data ? <DatabaseBackupStatus data={backup.data} locale={locale} t={t} /> : null}
                  {backup.error ? <p role="alert" className="text-rose-700">{t(`version.backup.${backup.error}`)}</p> : null}
                  {backup.local ? (
                    <Button size="sm" variant="primary" className="h-9 justify-self-start focus-visible:outline-offset-[-2px]"
                      isDisabled={backup.busy} onClick={backup.start}>
                      {backup.busy ? <Loader2 aria-hidden className="h-4 w-4 animate-spin motion-reduce:animate-none" /> : null}
                      {t(backup.busy ? "version.backup.running" : "version.backup.start")}
                    </Button>
                  ) : null}
                  {offsite ? (
                    <div className="mt-2 flex min-w-0 flex-wrap items-start gap-2 border-t border-slate-300 pt-3">
                      <OffsiteBackupStatus data={offsite} locale={locale} t={t} />
                      {offsite.reason !== "settings_unreadable" ? (
                        <Button size="sm" variant="primary" className="h-9 shrink-0 focus-visible:outline-offset-[-2px]"
                          onClick={() => setEditingBackup(true)}>
                          {t("version.offsite.setup")}
                        </Button>
                      ) : null}
                      {editingBackup ? (
                        <OffsiteDialog key={session?.user?.id} data={offsite} onClose={() => { setEditingBackup(false); refresh(); }} />
                      ) : null}
                    </div>
                  ) : null}
                </div>
              } />
            ) : null}
          </div>
          {isAdmin ? (
            <div className="flex flex-wrap gap-2">
              <Button variant="outline" onClick={() => setConfirmAction("restart")} isDisabled={serviceLocked}>
                {busy === "restart" ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4" />}
                {t("common.restart")}
              </Button>
              <Button variant="primary" onClick={() => setConfirmAction("upgrade")} isDisabled={serviceLocked}>
                {upgradeState.active || upgradeState.creating ? <Loader2 className="h-4 w-4 animate-spin" /> : <Rocket className="h-4 w-4" />}
                {t("common.upgrade")}
              </Button>
              <Button variant="outline" onClick={() => setConfirmAction("rollback")} isDisabled={!canRollback} className="border-amber-300 text-amber-700 hover:bg-amber-50">
                {busy === "rollback" ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4" />}
                {t("common.rollback")}
              </Button>
            </div>
          ) : null}
        </Card.Content>
        {confirmAction === "upgrade" && isAdmin && session?.user ? (
          <RouterUpgradeDialog key={session.user.id} disabled={serviceLocked} onClose={() => setConfirmAction(null)} onStart={(options) => {
            setConfirmAction(null);
            setError("");
            upgradeState.start(options);
          }} />
        ) : confirmCopy ? (
          <ConfirmAlertDialog
            open={!!confirmAction}
            title={confirmCopy.title}
            description={confirmCopy.description}
            confirmLabel={confirmCopy.confirmLabel}
            cancelLabel={t("common.cancel")}
            tone={confirmCopy.tone}
            // Only this card's own request makes the dialog busy. A status
            // blip must not trap it; a real conflict disables Confirm alone.
            busy={!!busy}
            confirmDisabled={upgradeState.active || upgradeState.creating || !!upgradeState.task?.persistenceError || (confirmAction !== "restart" && !canRollback)}
            onConfirm={confirmCurrentAction}
            onOpenChange={(open) => !open && setConfirmAction(null)}
          />
        ) : null}
      </Card>
      {upgradeState.visible ? <UpgradeProgressPanel
        task={upgradeState.creating ? null : upgradeState.task}
        creating={upgradeState.creating}
        cancelling={upgradeState.cancelling}
        skippingIdle={upgradeState.skippingIdle}
        reconnecting={upgradeState.reconnecting}
        unavailable={upgradeState.unavailable}
        actionError={upgradeState.actionError}
        onCancel={upgradeState.cancel}
        onSkipIdle={upgradeState.skipIdle}
        onClose={upgradeState.dismiss}
        onRetry={upgradeState.retry}
      /> : null}
    </div>
  );
}

function Info({ label, value }: { label: string; value?: React.ReactNode }) {
  return (
    <Card className="min-w-0 rounded-lg border bg-muted/30 p-0 shadow-none">
      <Card.Content className="min-w-0 p-3">
        <div className="mono-label text-muted-foreground">{label}</div>
        <div className="mt-2 min-w-0 wrap-anywhere text-sm font-medium">{value || "--"}</div>
      </Card.Content>
    </Card>
  );
}

async function pollHealthAndReload(maxAttempts = 60) {
  for (let i = 0; i < maxAttempts; i += 1) {
    await new Promise((resolve) => window.setTimeout(resolve, 1000));
    try {
      const res = await fetch("/v1/healthz", { cache: "no-store" });
      if (res.ok) {
        window.location.reload();
        return;
      }
    } catch {
      // service may be restarting
    }
  }
}
