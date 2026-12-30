"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Download } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError, parseJson } from "@/lib/api";
import { authFetch } from "@/lib/auth";
import { money, voucherNow } from "@/lib/market-vouchers";
import { downloadWalletCsv } from "@/lib/market-wallet-api";
import type { VoucherText } from "@/lib/voucher-text";
import { actionButton, heading, useVText } from "./voucher-controls";

const path = "/v1/market-wallet/voucher-sales";
type Total = {
  currency: string;
  method: string;
  orders: number;
  quantity: number;
  faceMinor: number;
  totalMinor: number;
  unrecoveredOrders: number;
  unrecoveredMinor: number;
};
type Sales = { month: string; months: string[]; totals: Total[] };

function CurrencySales({ rows, t }: { rows: Total[]; t: VoucherText }) {
  const { currency } = rows[0];
  const sum = (key: keyof Omit<Total, "currency" | "method">) => rows.reduce((n, row) => n + row[key], 0);
  const orders = sum("orders"), quantity = sum("quantity"), face = money(sum("faceMinor"));
  const reversed = sum("unrecoveredOrders"), missing = money(sum("unrecoveredMinor"), currency);
  return (
    <div className="grid min-w-0 gap-1 break-words text-xs text-slate-600 tabular-nums">
      <p className="flex flex-wrap items-baseline gap-x-2">
        {t("Amount due", "应收")}
        <strong className="break-all text-2xl font-semibold tracking-tight text-slate-900">
          {money(sum("totalMinor") - sum("unrecoveredMinor"), currency)}
        </strong>
      </p>
      <p>{t(`${orders} order${orders === 1 ? "" : "s"} · ${quantity} voucher${quantity === 1 ? "" : "s"} · Face value ${face}`,
        `${orders} 单 · ${quantity} 张 · 面额 ${face}`)}</p>
      {rows.length > 1 && rows.map((row) => (
        <p key={row.method} className="break-all">{row.method || t("Other", "其他")} {money(row.totalMinor - row.unrecoveredMinor, currency)}</p>
      ))}
      {reversed > 0 && <p className="text-amber-800">
        {t(`${reversed} payment${reversed === 1 ? " was" : "s were"} reversed. The unrecovered ${missing} is excluded.`,
          `另有 ${reversed} 单付款被撤回，${missing} 未收回，没有算进来。`)}
      </p>}
    </div>
  );
}

export function VoucherSales({ revision }: { revision: number }) {
  const { locale } = useLocaleText();
  const t = useVText();
  const current = new Date(voucherNow()).toISOString().slice(0, 7);
  const [selected, setSelected] = React.useState("");
  const month = selected || current;
  const [data, setData] = React.useState<Sales & { revision: number }>();
  const [failed, setFailed] = React.useState(false);
  const [retry, setRetry] = React.useState(0);
  const [exporting, setExporting] = React.useState(false);
  const [exportError, setExportError] = React.useState<"limit" | "failed">();

  React.useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setFailed(false);
    authFetch(`${path}?${new URLSearchParams({ month })}`, { cache: "no-store", signal })
      .then(parseJson<Sales>)
      .then((next) => {
        if (next.month !== month || !Array.isArray(next.months) || !Array.isArray(next.totals)) throw new Error("Invalid sales response");
        if (!signal.aborted) setData({ ...next, revision });
      })
      .catch(() => { if (!signal.aborted) setFailed(true); });
    return () => controller.abort();
  }, [month, revision, retry]);

  if (!failed && !data?.months.length) return null;
  const months = [...new Set([current, ...(data?.months ?? []), month])];
  const totals = !failed && data?.month === month && data.revision === revision ? data.totals : undefined;

  async function download() {
    const count = totals?.reduce((n, row) => n + row.orders, 0) ?? 0;
    if (count > 100_000) return setExportError("limit");
    setExportError(undefined);
    setExporting(true);
    try {
      await downloadWalletCsv(`${path}.csv?${new URLSearchParams({ month, locale })}`, `voucher-sales-${month}.csv`, count);
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return;
      setExportError(e instanceof ApiError && e.code === "WALLET_CSV_LIMIT" ? "limit" : "failed");
    } finally {
      setExporting(false);
    }
  }

  return (
    <section className="grid gap-2 border-t border-slate-200 pt-5" aria-labelledby="voucher-sales">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h2 id="voucher-sales" className={heading}>{t("Monthly sales", "每月卖出")}</h2>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <select value={month} aria-label={t("Sales month (UTC)", "卖出月份（UTC）")} disabled={exporting}
            className="h-9 rounded-lg border border-input bg-white px-2 text-sm tabular-nums text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            onChange={(event) => {
              setSelected(event.target.value === current ? "" : event.target.value);
              setExportError(undefined);
            }}>
            {months.map((m) => <option key={m} value={m}>{m}</option>)}
          </select>
          <Button size="sm" variant="outline" className={actionButton} isDisabled={!totals?.length || exporting} onPress={download}>
            <Download className="size-4" aria-hidden />{t("Export", "导出")}
          </Button>
        </div>
      </div>
      {failed ? (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
          {t("Couldn’t load monthly sales.", "每月卖出读取失败。")}
          <Button size="sm" variant="outline" className={actionButton} onPress={() => setRetry(retry + 1)}>{t("Retry", "重试")}</Button>
        </div>
      ) : !totals ? <p role="status" className="text-sm text-slate-600">{t("Loading…", "加载中…")}</p>
        : !totals.length ? <p className="text-sm text-slate-600">{t("No sales this month yet.", "这个月还没有卖出。")}</p>
        : [...new Set(totals.map((row) => row.currency))].map((currency) => (
          <CurrencySales key={currency} rows={totals.filter((row) => row.currency === currency)} t={t} />
        ))}
      {exportError && <Alert status="danger">{exportError === "limit"
        ? t("This month exceeds the export limit of 100,000 orders.", "本月超过 10 万单，无法导出。")
        : t("Couldn’t export. Try again.", "导出失败，请重试。")}</Alert>}
      <p className="text-xs text-slate-500">
        {t("Based on orders delivered in the UTC month, before payment processing fees.", "按已交付的订单和 UTC 月份统计，没有扣支付平台的手续费。")}
      </p>
    </section>
  );
}
