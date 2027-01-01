"use client";

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { startWorkspaceMove, type OnlineLease } from "@/lib/online-client-market";
import { moveError, pendingMove, readBackup, type Backup, type Move } from "@/lib/client-moves";
import type { MessageKey } from "@/lib/i18n";
import type { useWorkspaceMoves } from "./workspace-move";

export function MoveDialog({ lease, initial, model, sources, incoming, showResult, onClose }: {
  lease: OnlineLease;
  initial: string;
  model: ReturnType<typeof useWorkspaceMoves>;
  sources: OnlineLease[];
  incoming?: Move;
  showResult: (item: Move) => React.ReactNode;
  onClose: () => void;
}) {
  const { t } = useLocaleText();
  const { rows, data, refresh } = model;
  const [selected, choose] = React.useState(initial);
  const [backup, setBackup] = React.useState<Backup>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<MessageKey>();
  const [submitted, setSubmitted] = React.useState<string>();
  const moving = !!incoming && pendingMove(incoming);
  // Polls must never change the source the tenant is about to confirm.
  const source = sources.find(l => l.leaseId === selected);
  const counts = source && data.clients[source.leaseId];
  const showProgress = !!submitted || moving;
  const job = submitted ? data.moves.find(m => m.id === submitted) : incoming;
  const trigger = selected ? t("workspace.move.from", { old: rows.find(l => l.leaseId === selected)?.alias ?? "…" }) : t("workspace.move.import");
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
  return (
    <Modal.Backdrop isOpen isDismissable={!busy} onOpenChange={v => { if (!busy && !v) onClose(); }}>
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
            <Button variant="outline" className="h-9" isDisabled={busy} onPress={onClose}>{t(showProgress ? "common.close" : "common.cancel")}</Button>
            {!showProgress && <Button variant="primary" className="h-9" isDisabled={busy || (!source && !backup)} isPending={busy}
              onPress={() => void start()}>{t(selected ? "workspace.move.start" : "workspace.move.submit")}</Button>}
          </Modal.Footer>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
