"use client";

/* Hallmark · component: service dispute resolution · genre: modern-minimal · theme: existing Router system
 * states: default · hover · focus · active · disabled · loading · error · success
 * contrast: inherited Router tokens · pre-emit critique: P5 H5 E4 S5 R5 V4
 */

import * as React from "react";
import { Button, Modal } from "@heroui/react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DisputeNoteField, ServiceDisputeCard } from "@/components/market/service-dispute";
import { CopyTextButton } from "@/components/market/wallet-primitives";
import { clientTerminationHref } from "@/lib/client-termination";
import { getAdminMarketServiceDisputes, resolveMarketServiceDispute, type AdminServiceDispute } from "@/lib/market-wallet-api";
import { formatWalletUnits } from "@/lib/market-wallet-money";
import { failedDisputeDecision, refundMinor, validDisputeNote, type DisputeDecisionDraft } from "@/lib/service-dispute";
import { ownerDateText, ownerErrorText, OwnerField } from "./market-finance-shared";

function ReclaimFacts({ reclaim }: { reclaim: NonNullable<AdminServiceDispute["reclaim"]> }) {
  const { locale, t } = useLocaleText();
  const amount = formatWalletUnits(reclaim.capUnits, "$", locale);
  return <div className="grid min-w-0 gap-1 text-xs leading-5">
    <p className="font-medium text-foreground">{t(reclaim.state === "deciding" ? "settings.marketFinance.reclaimCap"
      : reclaim.violation ? "settings.marketFinance.reclaimNextDecision" : "settings.marketFinance.reclaimNextPayment", { amount })}</p>
    <a className="justify-self-start rounded underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" href={clientTerminationHref(reclaim.terminationId)} target="_blank" rel="noopener noreferrer">{t("online.exitRecord")}</a>
  </div>;
}

export function AdminDispute({ item, children }: { item: AdminServiceDispute; children?: React.ReactNode }) {
  const { locale, t } = useLocaleText();
  const money = (units: string) => formatWalletUnits(units, "$", locale);
  const facts = [
    [t("settings.marketFinance.disputeBuyer"), item.buyerEmail],
    [t("settings.marketFinance.disputeSeller"), item.sellerEmail],
    [t("settings.marketFinance.disputeStarted"), ownerDateText(item.startedAt, locale)],
    [t("settings.marketFinance.disputePaid"), money(item.paidUnits)],
    [t("settings.marketFinance.disputeReturned"), money(item.totalRefundedUnits)],
    [t("settings.marketFinance.disputeRefundable"), money(item.refundableUnits)],
  ];
  return <ServiceDisputeCard item={item}>
    <dl className="grid min-w-0 gap-2 rounded-md bg-slate-50 p-2 sm:grid-cols-3">
      {facts.map(([label, value]) => <div key={label} className="min-w-0">
        <dt className="text-xs text-slate-600">{label}</dt>
        <dd className="tabular-nums">{value || "—"}</dd>
      </div>)}
    </dl>
    {item.reclaim && <ReclaimFacts reclaim={item.reclaim} />}
    <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
      <div className="flex min-w-0 items-center gap-2 text-xs text-slate-600">
        <span>{t("settings.marketFinance.holds.contractId")} <code>{item.contractId}</code></span>
        <CopyTextButton size="sm" value={item.contractId} className="border-input focus-visible:outline-offset-[-2px]" />
      </div>
      {children}
    </div>
  </ServiceDisputeCard>;
}

export function MarketFinanceDisputesPanel() {
  const { t } = useLocaleText();
  const [disputes, setDisputes] = React.useState<AdminServiceDispute[]>([]);
  const [draft, setDraft] = React.useState<DisputeDecisionDraft | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<unknown>();

  const reload = React.useCallback(async () => {
    const items = await getAdminMarketServiceDisputes();
    setDisputes(items);
    return items;
  }, []);
  React.useEffect(() => { void reload().catch(setError); }, [reload]);

  const close = () => { setDraft(null); setError(undefined); };
  const amountMinor = draft?.decision ? refundMinor(draft.decision, draft.amount, draft.selected.refundableUnits) : null;
  const ready = !busy && draft?.confirmed && validDisputeNote(draft.note) && amountMinor != null;
  const feedback = error ? <p role="alert" className="text-sm text-destructive [overflow-wrap:anywhere]">{ownerErrorText(t, error)}</p> : null;
  const submit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!ready || !draft?.decision || amountMinor == null) return;
    setBusy(true);
    setError(undefined);
    try {
      await resolveMarketServiceDispute(draft.selected.id, draft.selected.version, draft.decision, amountMinor, draft.note.trim());
      setDraft(null);
      await reload().catch(setError);
    } catch (cause) {
      const next = failedDisputeDecision(draft, cause, await reload().catch(() => undefined));
      setDraft(next.draft);
      setError(next.error);
    } finally {
      setBusy(false);
    }
  };

  return <section className="grid min-w-0 gap-3" aria-labelledby="service-disputes-heading">
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <h4 id="service-disputes-heading" className="text-xs font-semibold uppercase tracking-wide text-slate-500">
        {t("settings.marketFinance.serviceDisputes")}
        {disputes.length > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{disputes.length}</span>}
      </h4>
      <InfoHint>{t("settings.marketFinance.serviceDisputesNote")}</InfoHint>
      <Button size="sm" variant="ghost" className="ml-auto h-9" isDisabled={busy}
        onPress={() => { setError(undefined); void reload().catch(setError); }}>{t("common.reload")}</Button>
    </div>
    {!draft && feedback}
    {disputes.length ? disputes.map(item => <AdminDispute key={item.id} item={item}>
      <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={() => {
        setDraft({ selected: item, amount: "", note: "", confirmed: false });
        setError(undefined);
      }}>{t("settings.marketFinance.resolveDispute")}</Button>
    </AdminDispute>) : <p className="text-sm text-muted-foreground">{t("settings.marketFinance.noServiceDisputes")}</p>}

    <Modal.Backdrop isOpen={!!draft} onOpenChange={open => { if (!open && !busy) close(); }}>
      <Modal.Container placement="center">
        <Modal.Dialog className="light w-[min(600px,calc(100vw-2rem))] max-w-none !bg-white !text-slate-900">
          <Modal.CloseTrigger />
          <Modal.Header><Modal.Heading>{t("settings.marketFinance.resolveDispute")}</Modal.Heading></Modal.Header>
          {draft && <form className="min-w-0" onSubmit={submit}>
            <Modal.Body className="grid max-h-[60vh] min-w-0 gap-3 overflow-y-auto text-sm">
              <AdminDispute item={draft.selected} />
              <fieldset className="flex min-w-0 flex-wrap gap-4">
                <legend className="font-medium">{t("settings.marketFinance.disputeDecision")}</legend>
                {(["refund", "no_refund"] as const).map(value => <label key={value} className="flex h-9 items-center gap-2">
                  <input type="radio" name="decision" value={value} required disabled={busy} checked={draft.decision === value}
                    onChange={() => setDraft({ ...draft, decision: value, confirmed: false })} />
                  {t(value === "refund" ? "settings.marketFinance.disputeRefund" : "settings.marketFinance.disputeNoRefund")}
                </label>)}
              </fieldset>
              {draft.decision === "refund" && <OwnerField label={t("settings.marketFinance.disputeRefundAmount")}
                inputMode="decimal" value={draft.amount} placeholder="0.00" required disabled={busy}
                onChange={event => setDraft({ ...draft, amount: event.target.value, confirmed: false })}
                invalid={!!draft.amount && amountMinor == null} help={t("settings.marketFinance.disputeRefundLimit")}
                inputClassName="h-9 focus-visible:outline-offset-[-2px]" />}
              <DisputeNoteField side="owner" value={draft.note} onChange={note => setDraft({ ...draft, note })} disabled={busy} />
              <label className="flex items-start gap-2 text-xs leading-5">
                <input type="checkbox" className="mt-1" checked={draft.confirmed} disabled={busy}
                  onChange={event => setDraft({ ...draft, confirmed: event.target.checked })} />
                {t("settings.marketFinance.disputeConfirm")}
              </label>
            </Modal.Body>
            {feedback}
            <Modal.Footer>
              <Button type="button" variant="outline" className="min-h-11" isDisabled={busy} onPress={close}>{t("common.cancel")}</Button>
              <Button type="submit" isDisabled={!ready} className="min-h-11">{t(busy ? "common.loading" : "settings.marketFinance.disputeSubmit")}</Button>
            </Modal.Footer>
          </form>}
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  </section>;
}
