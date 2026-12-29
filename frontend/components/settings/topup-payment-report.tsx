"use client";

import { Button } from "@heroui/react";
import { ArrowUpRight } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { chainTransactionUrl } from "@/lib/market-explorer";
import type { TopupPaymentReport } from "@/lib/market-wallet-api";

export function PaymentReportDetails({ report, alipay = false, busy, onDismiss }: {
  report?: TopupPaymentReport | null;
  alipay?: boolean;
  busy: boolean;
  onDismiss: () => void;
}) {
  const { t, locale } = useLocaleText();
  if (!report || report.result) return null;
  const explorer = !alipay && report.chain && chainTransactionUrl(report.chain, report.reference);
  return <section className="grid min-w-0 gap-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm">
    <h4 className="text-xs font-semibold uppercase tracking-wide text-amber-800">{t("marketCheckout.report.reported")}</h4>
    <p className="break-all">
      {t(alipay ? "marketCheckout.report.alipay" : "marketCheckout.report.hash")} · {" "}
      {explorer ? <a href={explorer} target="_blank" rel="noopener noreferrer"
        className="font-mono text-accent underline underline-offset-2 focus-visible:outline-offset-[-2px]">
        {report.reference}<ArrowUpRight className="ml-1 inline size-3" aria-hidden />
      </a> : <span className="font-mono">{report.reference}</span>}
    </p>
    <time dateTime={report.submittedAt} className="text-xs text-slate-700">
      {t("marketCheckout.report.submitted", { time: new Date(report.submittedAt).toLocaleString(locale), count: report.count })}
    </time>
    <p className="text-amber-900">{t(alipay ? "marketCheckout.report.checkAlipay" : "marketCheckout.report.checkHash")}</p>
    <Button type="button" variant="outline" size="sm" className="h-9 justify-self-start" isDisabled={busy} onPress={onDismiss}>
      {t("marketCheckout.report.dismiss")}
    </Button>
  </section>;
}
