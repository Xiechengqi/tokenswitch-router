"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { WalletBadge } from "@/components/market/wallet-primitives";
import { addMarketServiceDisputeNote, type DisputeSide, type MarketServiceDispute } from "@/lib/market-wallet-api";
import { moneyErrorText } from "@/lib/money-errors";
import { canWriteDisputeNote, disputeText, validDisputeNote } from "@/lib/service-dispute";

export function DisputeNoteField({ side, value, onChange, disabled }: {
  side: DisputeSide | "owner"; value: string; onChange: (value: string) => void; disabled: boolean;
}) {
  const { t } = useLocaleText();
  const hint = React.useId();
  return <label className="grid min-w-0 gap-1 text-sm">
    <span className="font-medium">{t(side === "owner" ? "marketWallet.disputes.decision" : "marketWallet.disputes.statement")}</span>
    <textarea rows={3} required minLength={5} maxLength={1000} disabled={disabled} value={value}
      onChange={event => onChange(event.target.value)} aria-describedby={hint}
      aria-invalid={!!value && !validDisputeNote(value)}
      className="min-w-0 w-full resize-y rounded-lg border border-input bg-white px-3 py-1.5 text-sm focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring" />
    <span id={hint} className="text-xs leading-5 text-slate-600">
      {t(`marketWallet.disputes.${side}Hint`)} {t("marketWallet.disputes.length")}
    </span>
  </label>;
}

function StatementForm({ item, side, onSaved }: {
  item: MarketServiceDispute; side: DisputeSide; onSaved: (updated: MarketServiceDispute) => void;
}) {
  const { t } = useLocaleText();
  const [note, setNote] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy || !validDisputeNote(note)) return;
    setBusy(true);
    setError("");
    try {
      onSaved(await addMarketServiceDisputeNote(item.id, note.trim()));
    } catch (cause) {
      setError(moneyErrorText(cause, t));
    } finally {
      setBusy(false);
    }
  };
  return <form className="grid min-w-0 gap-2 border-t border-slate-200 pt-2" onSubmit={submit}>
    <DisputeNoteField side={side} value={note} onChange={setNote} disabled={busy} />
    {error && <p role="alert" className="text-xs text-rose-800">{error}</p>}
    <Button type="submit" size="sm" variant="outline" className="h-9 justify-self-end" isDisabled={busy || !validDisputeNote(note)}>
      {t(busy ? "common.loading" : "marketWallet.disputes.submit")}
    </Button>
  </form>;
}

export function ServiceDisputeCard({ item, side, onSaved, children }: {
  item: MarketServiceDispute; side?: DisputeSide; onSaved?: (updated: MarketServiceDispute) => void; children?: React.ReactNode;
}) {
  const { t, locale } = useLocaleText();
  const text = disputeText(item, locale, t);
  const open = item.status === "open";
  return <article id={side === "seller" ? `service-dispute-${item.id}` : undefined} tabIndex={-1}
    className="grid min-w-0 scroll-mt-24 gap-3 rounded-lg border border-slate-300 p-3 text-sm [overflow-wrap:anywhere] focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring">
    <header className="flex min-w-0 flex-wrap items-start justify-between gap-2">
      <div className="grid min-w-0 gap-1">
        <strong className="font-semibold">{text.name}</strong>
        <p>{text.reason}</p>
        <p className="text-xs text-slate-600">{text.dates}</p>
      </div>
      <WalletBadge tone={open ? "warning" : "success"}>
        {t(open ? "marketWallet.disputes.statusOpen" : "marketWallet.disputes.statusResolved")}
      </WalletBadge>
    </header>
    {text.reclaimNote && <p className="whitespace-pre-wrap text-xs leading-5">{text.reclaimNote}</p>}
    {item.reasonCode !== "seller_reclaim" && <dl className="grid min-w-0 gap-3 sm:grid-cols-2">
      {(["buyer", "seller"] as const).map(party => <div key={party} className="min-w-0">
        <dt className="mb-1 text-xs font-medium text-slate-600">{t(`marketWallet.disputes.${party}`)}</dt>
        <dd className="whitespace-pre-wrap">{text[party]}</dd>
      </div>)}
    </dl>}
    {text.result && <div className="grid min-w-0 gap-1 border-t border-slate-200 pt-2">
      <p className="font-semibold tabular-nums">{text.result}</p>
      {item.decisionNote && <>
        <p className="text-xs font-medium text-slate-600">{t("marketWallet.disputes.decision")}</p>
        <p className="whitespace-pre-wrap">{item.decisionNote}</p>
      </>}
    </div>}
    {side && onSaved && canWriteDisputeNote(item, side) && <StatementForm item={item} side={side} onSaved={onSaved} />}
    {children}
  </article>;
}
