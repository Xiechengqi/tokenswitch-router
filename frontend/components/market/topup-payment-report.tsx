"use client";

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { reportTopupPayment, type MarketWalletTopup } from "@/lib/market-wallet-api";
import { formatCnyFen, formatMinorUsd } from "@/lib/market-wallet-money";
import { reportState, validPaymentReference } from "@/lib/topup-report";
import { walletErrorCode, walletErrorText } from "@/lib/wallet-errors";

export function TopupPaymentReport({ order, onChange }: {
  order: MarketWalletTopup;
  onChange: (order: MarketWalletTopup) => void;
}) {
  const { t, locale } = useLocaleText();
  const state = reportState(order);
  const report = order.paymentReport;
  const [editing, setEditing] = React.useState(false);
  const [reference, setReference] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const hint = React.useId();
  if (!state) return null;

  const alipay = !!order.perpay;
  const field = t(alipay ? "marketCheckout.report.alipay" : "marketCheckout.report.hash");
  const help = t(alipay ? "marketCheckout.report.digits" : "marketCheckout.report.letters");
  const value = reference.trim();
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy) return;
    if (!validPaymentReference(value, alipay)) return setError(help);
    setBusy(true);
    setError("");
    try {
      onChange(await reportTopupPayment(order.id, value));
      setEditing(false);
      setReference("");
    } catch (cause) {
      switch (walletErrorCode(cause)) {
        case "TOPUP_PAYMENT_ALREADY_CREDITED": setError(t("marketCheckout.report.used")); break;
        case "TOPUP_REPORT_LIMIT": setError(t("marketCheckout.report.limit")); break;
        case "TOPUP_REPORT_CLOSED": setError(t("marketCheckout.report.closed")); break;
        case "TOPUP_REPORT_INVALID": setError(help); break;
        default: setError(walletErrorText(cause, t));
      }
    } finally {
      setBusy(false);
    }
  };
  const showForm = order.canReportPayment && (editing || state !== "pending");
  return <div className="grid min-w-0 gap-2 border-t border-slate-200 pt-4 text-sm">
    <p role="status" className="font-semibold text-slate-900">
      {t(state === "pending" ? "marketCheckout.report.pending" : state === "not_found"
        ? "marketCheckout.report.notFound" : "marketCheckout.report.title")}
    </p>
    <p className="break-all text-xs text-slate-600">
      {order.perpay ? formatCnyFen(order.perpay.cnyAmountFen) : formatMinorUsd(order.amountMinor)} · {order.id}
    </p>
    {report ? <div className="grid gap-1 text-sm">
      <p className="break-all">{field} · <span className="font-mono">{report.reference}</span></p>
      <time dateTime={report.submittedAt} className="text-xs text-slate-600">
        {t("marketCheckout.report.submitted", { time: new Date(report.submittedAt).toLocaleString(locale), count: report.count })}
      </time>
    </div> : null}
    {showForm ? <form onSubmit={submit} className="grid min-w-0 gap-2">
      <label className="grid min-w-0 gap-1 font-medium">{field}
        <input className="h-9 min-w-0 rounded-lg border border-input bg-white px-3 font-mono text-sm focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          value={reference} onChange={event => { setReference(event.target.value); setError(""); }}
          aria-describedby={hint} autoComplete="off" autoCapitalize="none" spellCheck={false}
          inputMode={alipay ? "numeric" : "text"} disabled={busy} />
      </label>
      <p id={hint} className="text-xs text-slate-600">{help}</p>
      <p className="text-sm text-slate-700">{t("marketCheckout.report.help")}</p>
      {error ? <Alert status="danger" role="alert"><MoneyError>{error}</MoneyError></Alert> : null}
      <div className="flex flex-wrap gap-2">
        <Button type="submit" variant="primary" className="h-9" isDisabled={busy || !value || (state === "pending" && value === report?.reference)}>
          {t("marketCheckout.report.submit")}
        </Button>
        {editing ? <Button type="button" className="h-9" variant="outline" isDisabled={busy} onPress={() => { setEditing(false); setError(""); }}>
          {t("common.cancel")}
        </Button> : null}
      </div>
    </form> : order.canReportPayment ? <Button type="button" variant="outline" className="h-9 justify-self-start"
      onPress={() => { setReference(report?.reference ?? ""); setEditing(true); }}>
      {t("marketCheckout.report.edit")}
    </Button> : <p className="text-xs text-slate-600">{t("marketCheckout.report.closed")}</p>}
  </div>;
}
