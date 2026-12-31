"use client";

import * as React from "react";
import { Button, toast } from "@heroui/react";
import { ArrowRight, Copy } from "lucide-react";
import { lazyModule, preloadOnIntent } from "@/components/common/lazy-module";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientUpgradeControl } from "../client-upgrade-button";
import { getWorkspaceMoves, cancelWorkspaceMove, type OnlineLease } from "@/lib/online-client-market";
import { canCancel, moveError, moveOptions, moveShop, pendingMove, type Move, type Moves } from "@/lib/client-moves";
import { workspaceChanged } from "@/lib/client-workspace";
import { useLoginContextKey } from "@/lib/use-login-context";
import { bindVisibleInterval } from "@/lib/visible-interval";
import { LeaseActions } from "./lease-actions";

const empty: Moves = { clients: {}, moves: [] };
const control = "h-9 max-w-full min-w-0 text-xs focus-visible:outline-offset-[-2px]";

export function useWorkspaceMoves(rows: OnlineLease[], detail?: string) {
  const login = useLoginContextKey();
  const [snapshot, set] = React.useState<{ data: Moves; login: string }>();
  const [revision, refresh] = React.useReducer((n: number) => n + 1, 0);
  const data = snapshot?.login === login ? snapshot.data : empty;
  const active = data.moves.some(pendingMove);
  const scope = detail || rows.filter(l => l.state === "active").map(l => l.leaseId).join(",");
  React.useEffect(() => {
    if (!scope) return;
    const controller = new AbortController();
    let loading = false;
    const read = async () => {
      if (loading) return;
      loading = true;
      try {
        const progress = !!detail || active;
        const next = await getWorkspaceMoves(progress, controller.signal);
        if (controller.signal.aborted) return;
        set(prev => ({ login, data: { ...next, clients: progress && prev?.login === login ? prev.data.clients : next.clients } }));
        if (active && !next.moves.some(pendingMove)) window.dispatchEvent(new Event(workspaceChanged));
      } catch {
        // A failed poll cannot conclude that a held Client is available again.
      } finally { loading = false; }
    };
    const stop = bindVisibleInterval(read, active ? 2000 : 30000);
    return () => { controller.abort(); stop(); };
  }, [scope, login, active, revision, detail]);
  return { rows, data, refresh };
}

export function MoveHint() {
  const { t } = useLocaleText();
  return <a href={moveShop} className="inline-flex min-h-9 min-w-0 items-center text-xs leading-5 text-sky-800 underline underline-offset-2 focus-visible:outline-offset-[-2px]">
    {t("workspace.move.hint")}
  </a>;
}

export function MoveResult({ job, end, refresh }: { job: Move; end: boolean; refresh: () => void }) {
  const { t } = useLocaleText();
  const [busy, setBusy] = React.useState(false);
  const result = job.result;
  // Advice about the ZIP file only fits an import.
  const failure = !job.backup && job.error === "move_invalid" ? "workspace.move.failed" : moveError(job.error);
  async function cancel() {
    setBusy(true);
    try { await cancelWorkspaceMove(job.id); }
    catch (error) { toast.danger(t(moveError(error))); }
    finally { refresh(); setBusy(false); }
  }
  return <div className="grid min-w-0 gap-2 break-words rounded-lg border border-input bg-slate-50 p-3 text-xs leading-5">
    <strong role="status" className="break-all text-slate-900">
      {job.state === "failed" ? t(failure) :
        t(job.state === "completed" && job.backup ? "workspace.move.imported" : `workspace.move.${job.state}`, { new: job.new })}
    </strong>
    {pendingMove(job) && <span>{t("workspace.move.background")}</span>}
    {job.state === "restoring" && job.error !== "move_cancelled" && <span>{t(failure)}</span>}
    {canCancel(job) && <Button size="sm" variant="outline" className={control} isPending={busy} isDisabled={busy}
      onPress={() => void cancel()}>{t(job.backup ? "common.cancel" : "workspace.move.cancel")}</Button>}
    {result && <>
      {result.shares.length > 0 && <span>{t(result.shares.some(link => link.old !== link.new) ? "workspace.move.direct" : "workspace.move.same")}</span>}
      {result.shares.map(link => <div key={link.new} className="grid min-w-0 gap-1 border-t border-slate-300 pt-2">
        {link.old !== link.new && <span className="break-all text-slate-600">{link.old}</span>}
        <div className="flex min-w-0 items-center gap-2">
          {link.old !== link.new && <ArrowRight aria-hidden className="size-4 shrink-0" />}
          <span className="min-w-0 grow break-all font-medium">{link.new}</span>
          <Button size="sm" isIconOnly variant="outline" className="size-9 shrink-0" aria-label={t("workspace.move.copyAddress")}
            onPress={async () => {
              try { await navigator.clipboard.writeText(link.new); toast.success(t("common.copySuccess")); }
              catch { toast.danger(t("common.copyFailed")); }
            }}><Copy aria-hidden className="size-4" /></Button>
        </div>
        {link.pending && <span className="text-amber-900">{t("workspace.move.pending")}</span>}
        {link.reauthorize && <span className="text-amber-900">{t("workspace.move.grant")}</span>}
      </div>)}
      {!!(result.routes || result.keys) && <p>{t(result.routes && result.keys ? "workspace.move.gateway" :
        result.routes ? "workspace.move.routes" : "workspace.move.keys")}</p>}
      {!!result.relogin.length && <p>{t("workspace.move.relogin", { items: result.relogin.join(", ") })}</p>}
      {!!result.bound.length && <p className="break-all">{t("workspace.move.bound", { items: result.bound.join(", ") })}</p>}
      {end && !job.backup && <LeaseActions id={job.oldLeaseId} active canEnd interrupted={false} moved endOld
        showConsole={false} onChanged={() => { refresh(); window.dispatchEvent(new Event(workspaceChanged)); }} />}
    </>}
  </div>;
}

const [MoveDialog, preloadMove] = lazyModule(
  async () => (await import("./move-dialog")).MoveDialog,
  { regions: ["client-market", "clients"] },
);

export function useMoveCard(lease: OnlineLease, model: ReturnType<typeof useWorkspaceMoves>) {
  const { t } = useLocaleText();
  const { data, rows, refresh } = model;
  const { sources, upgrade, incoming, outgoing, empty, offline } = moveOptions(lease.leaseId, rows, data);
  const [initial, setInitial] = React.useState<string>();
  const open = initial !== undefined;
  const moving = !!incoming && pendingMove(incoming);
  const source = sources[0];
  const showResult = (item: Move) => <MoveResult job={item} refresh={refresh}
    end={rows.some(l => l.leaseId === item.oldLeaseId && l.state === "active")} />;
  const moved = outgoing?.state === "completed";
  const blocked = (!!outgoing && outgoing.state !== "cleanup") || moving;
  const actions = (add: () => void) => <>
    {empty && source && <Button size="sm" variant="primary" className={control} {...preloadOnIntent(preloadMove)} onPress={() => setInitial(source.leaseId)}>
      <span className="truncate">{t("workspace.move.from", { old: sources[0].alias })}</span>
    </Button>}
    <Button size="sm" className={control} variant={source ? "outline" : "primary"} onPress={add}>{t("workspace.add")}</Button>
    {empty && !source && <Button size="sm" variant="ghost" className={control + " text-sky-800 underline underline-offset-2"}
      {...preloadOnIntent(preloadMove)} onPress={() => setInitial("")}>{t("workspace.move.import")}</Button>}
    {upgrade && !source && <div className="flex min-w-0 basis-full flex-wrap items-center gap-2 font-normal">
      <span>{t("workspace.move.upgrade")}</span>
      <ClientUpgradeControl installationId={upgrade.leaseId} leased upgradeTarget={upgrade.alias} canInspect available />
    </div>}
    {offline && !source && <p className="basis-full font-normal text-slate-600">{t("workspace.move.offline")}</p>}
  </>;
  const panel = <>
    {outgoing ? <p role="status" className="min-w-0 break-all text-sm font-medium">
      {moved ? t("workspace.move.old", { new: outgoing.new }) : outgoing.state === "cleanup" ? t("workspace.move.restored") : t(`workspace.move.${outgoing.state}`, { new: outgoing.new })}
    </p> : incoming && !open && showResult(incoming)}
    {open && <MoveDialog lease={lease} initial={initial} model={model} sources={sources} incoming={incoming}
      showResult={showResult} onClose={() => setInitial(undefined)} />}
  </>;
  return { blocked, moved, panel, actions };
}
