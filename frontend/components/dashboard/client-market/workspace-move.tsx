"use client";

import * as React from "react";
import { Button, Modal, toast } from "@heroui/react";
import { ArrowRight, Copy } from "lucide-react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClientUpgradeControl } from "../client-upgrade-button";
import { getWorkspaceMoves, startWorkspaceMove, cancelWorkspaceMove, type OnlineLease } from "@/lib/online-client-market";
import { canCancel, moveError, moveOptions, moveShop, pendingMove, readBackup, type Backup, type Move, type Moves } from "@/lib/client-moves";
import { workspaceChanged } from "@/lib/client-workspace";
import { useLoginContextKey } from "@/lib/use-login-context";
import { bindVisibleInterval } from "@/lib/visible-interval";
import type { MessageKey } from "@/lib/i18n";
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

export function useMoveCard(lease: OnlineLease, model: ReturnType<typeof useWorkspaceMoves>) {
  const { t } = useLocaleText();
  const { data, rows, refresh } = model;
  const { sources, upgrade, incoming, outgoing, empty, offline } = moveOptions(lease.leaseId, rows, data);
  const [open, setOpen] = React.useState(false);
  const [selected, choose] = React.useState("");
  const [backup, setBackup] = React.useState<Backup>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<MessageKey>();
  const [submitted, setSubmitted] = React.useState<string>();
  const moving = !!incoming && pendingMove(incoming);
  // Polls must never change the source the tenant is about to confirm.
  const source = open ? sources.find(l => l.leaseId === selected) : sources[0];
  const counts = source && data.clients[source.leaseId];
  const showProgress = !!submitted || moving;
  const job = submitted ? data.moves.find(m => m.id === submitted) : incoming;
  const trigger = selected ? t("workspace.move.from", { old: rows.find(l => l.leaseId === selected)?.alias ?? "…" }) : t("workspace.move.import");
  const reset = () => { setError(undefined); setBackup(undefined); setSubmitted(undefined); choose(""); };
  async function selectFile(file?: File) {
    setBackup(undefined); setError(undefined);
    if (!file) return;
    setBusy(true);
    try { setBackup(await readBackup(file, rows.filter(l => !l.releasedAt).map(l => l.leaseId))); }
    catch (e) { setError(moveError(e)); }
    finally { setBusy(false); }
  }
  async function start() {
    const input = source?.leaseId ?? backup?.data;
    if (!input || busy) return;
    setBusy(true); setError(undefined);
    try {
      const response = await startWorkspaceMove(lease.leaseId, input);
      setSubmitted(response.id); setBackup(undefined);
    } catch (e) { setError(moveError(e)); }
    finally { refresh(); setBusy(false); }
  }
  const showResult = (item: Move) => <MoveResult job={item} refresh={refresh}
    end={rows.some(l => l.leaseId === item.oldLeaseId && l.state === "active")} />;
  const moved = outgoing?.state === "completed";
  const blocked = (!!outgoing && outgoing.state !== "cleanup") || moving;
  const actions = (add: () => void) => <>
    {empty && source && <Button size="sm" variant="primary" className={control} onPress={() => { reset(); choose(source.leaseId); setOpen(true); }}>
      <span className="truncate">{t("workspace.move.from", { old: sources[0].alias })}</span>
    </Button>}
    <Button size="sm" className={control} variant={source ? "outline" : "primary"} onPress={add}>{t("workspace.add")}</Button>
    {empty && !source && <Button size="sm" variant="ghost" className={control + " text-sky-800 underline underline-offset-2"}
      onPress={() => { reset(); setOpen(true); }}>{t("workspace.move.import")}</Button>}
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
    {open && <Modal.Backdrop isOpen isDismissable={!busy} onOpenChange={v => { if (!busy && !v) { setOpen(false); reset(); } }}>
      <Modal.Container placement="center">
        <Modal.Dialog className="w-[min(480px,calc(100vw-2rem))]">
          <Modal.CloseTrigger />
          <Modal.Header className="min-w-0 pr-12"><Modal.Heading className="break-all">
            {showProgress ? lease.alias : trigger}
          </Modal.Heading></Modal.Header>
          <Modal.Body className="grid min-w-0 gap-3 text-sm leading-6">
            {showProgress ? job ? showResult(job) : <p role="status">{t("common.loading")}</p> : <>
              {selected && sources.length > 0 && (sources.length > 1 || !source) && <CompactSelect value={selected} options={sources.map(l => ({ value: l.leaseId, label: l.alias }))}
                ariaLabel={t("workspace.move.choose")} onChange={choose} disabled={busy} triggerClassName="h-9" />}
              {selected && !source && <p role="alert">{t("workspace.move.unreachable")}</p>}
              {!selected && <label className="grid min-w-0 gap-2">{t("workspace.move.file")}
                <input type="file" accept=".zip,application/zip" className="h-9 w-full min-w-0 rounded-lg border border-input p-1 text-xs file:mr-2 file:rounded file:bg-slate-100 file:px-2 file:py-1 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                  disabled={busy} onChange={e => void selectFile(e.currentTarget.files?.[0])} />
              </label>}
              {(counts || backup) && <p className="font-medium">{t("workspace.move.count", { accounts: counts?.moveAccounts ?? backup!.accounts, shares: counts?.moveShares ?? backup!.shares })}</p>}
              {source && <p>{t("workspace.move.pause")}</p>}
              <p className="break-words rounded-lg border border-amber-300 bg-amber-50 p-3 text-amber-950">{t("workspace.move.copy", { new: lease.alias })}</p>
              <p>{t("workspace.move.skip")}</p>
              {error && <p role="alert" className="text-danger">{t(error)}</p>}
            </>}
          </Modal.Body>
          <Modal.Footer>
            <Button variant="outline" className="h-9" isDisabled={busy} onPress={() => { setOpen(false); reset(); }}>{t(showProgress ? "common.close" : "common.cancel")}</Button>
            {!showProgress && <Button variant="primary" className="h-9" isDisabled={busy || (!source && !backup)} isPending={busy}
              onPress={() => void start()}>{t(selected ? "workspace.move.start" : "workspace.move.submit")}</Button>}
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>}
  </>;
  return { blocked, moved, panel, actions };
}
