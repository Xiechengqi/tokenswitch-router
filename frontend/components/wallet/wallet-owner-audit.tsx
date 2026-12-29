"use client";

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import Link from "next/link";
import { Button } from "@heroui/react";
import { ArrowUpRight, RefreshCw } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MarketFinanceTopupOwnerActionDialog } from "@/components/settings/market-finance-topup-owner-actions";
import { financeDeskHref, perpayOrderHref } from "@/lib/finance-navigation";
import {
  getMarketFinanceTopups,
  type MarketFinanceTopup,
} from "@/lib/market-wallet-api";
import { formatMinorUsd } from "@/lib/market-wallet-money";
import { fullyReversed } from "@/lib/topup-reversal";
import { walletErrorText } from "@/lib/wallet-errors";

const HEADING = "shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500";
const ROW_ACTION =
  "inline-flex h-9 shrink-0 items-center rounded-lg border border-slate-300 bg-white px-3 text-sm font-medium text-slate-900 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 active:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50";

export const WALLET_AUDIT_ID = "wallet-audit";

export function WalletOwnerAudit({ onChanged }: { onChanged: () => Promise<void> }) {
  const { locale, t: translate } = useLocaleText();
  const t = (en: string, zh: string) => (locale === "zh-CN" ? zh : en);
  const [items, setItems] = React.useState<MarketFinanceTopup[] | null>(null);
  const [error, setError] = React.useState("");
  const [open, setOpen] = React.useState<MarketFinanceTopup | null>(null);
  const [notice, setNotice] = React.useState("");

  const load = React.useCallback(async () => {
    setError("");
    try {
      // The admin list already holds only orders needing a person; take every page.
      const all: MarketFinanceTopup[] = [];
      let cursor: string | undefined;
      for (let page = 0; page < 10; page++) {
        const result = await getMarketFinanceTopups(cursor);
        all.push(...result.items);
        if (!result.nextCursor) break;
        cursor = result.nextCursor;
      }
      setItems(all.reverse());
    } catch (cause) {
      setError(walletErrorText(cause, translate));
    }
  }, [translate]);
  React.useEffect(() => { void load(); }, [load]);

  const time = (value: string) => new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(value));
  const statusText = (status: string) =>
    ({
      credited: translate("marketWallet.status.credited"),
      review_required: t("Needs review", "待人工核对"),
      create_unknown: t("Creation unknown", "创建结果未知"),
      pending: t("Unpaid, stale", "未付款（滞留）"),
      created: t("Created, stale", "已创建（滞留）"),
      creating: t("Creating, stale", "创建中（滞留）"),
      verifying: t("Verifying, stale", "确认中（滞留）"),
    })[status] ?? status;

  return (
    <section id={WALLET_AUDIT_ID} aria-labelledby="wallet-audit-title" className="grid min-w-0 scroll-mt-4 gap-2 border-t border-slate-200 pt-5">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h2 id="wallet-audit-title" className={HEADING}>
          {t("Audit", "审计")}
          {items?.length ? <span className="ml-1.5 tabular-nums text-slate-400">{items.length}</span> : null}
        </h2>
        <span className="text-xs text-slate-400">{t("Router Owner only", "仅 Router Owner 可见")}</span>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <Button size="sm" variant="ghost" className="h-9" onPress={() => void load()} aria-label={t("Reload", "刷新")}>
            <RefreshCw className="size-4" aria-hidden />
          </Button>
          <Link className="inline-flex h-9 items-center gap-1 rounded-lg px-2.5 text-xs font-medium text-accent hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" href={financeDeskHref("cases")}>
            {t("Finance desk", "完整财务台")}<ArrowUpRight className="size-3.5" aria-hidden />
          </Link>
        </div>
      </div>
      {notice ? <p role="status" className="border-l-2 border-emerald-400 bg-emerald-50 px-3 py-2 text-sm text-emerald-800">{notice}</p> : null}
      {error ? <p role="alert" className="border-l-2 border-rose-400 bg-rose-50 px-3 py-2 text-sm text-rose-700"><MoneyError>{error}</MoneyError></p> : null}
      {items === null && !error ? <p role="status" className="text-sm text-slate-500">{t("Loading…", "加载中…")}</p> : null}
      {items && !items.length ? (
        <div className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
          {t("No top-ups need you.", "没有需要处理的充值。")}
        </div>
      ) : null}
      {items?.length ? (
        <ul className="divide-y divide-slate-200 rounded-xl border border-slate-200 bg-white shadow-sm">
          {items.map((order) => (
            <li key={order.id} className="flex min-w-0 flex-wrap items-center justify-between gap-3 px-4 py-3">
              <div className="grid min-w-0 gap-0.5">
                <p className="text-sm text-slate-700">
                  <strong className="tabular-nums text-slate-900">{formatMinorUsd(order.amountMinor)}</strong>
                  {" · "}
                  <span className={order.status === "review_required" ? "font-medium text-amber-700" : undefined}>{fullyReversed(order) ? translate("settings.marketFinance.topupRecovery.fullyReversed") : statusText(order.status)}</span>
                </p>
                <p className="break-all text-xs text-slate-500">
                  {order.userEmail ?? order.userId} · {time(order.createdAt)}
                </p>
              </div>
              {order.gatewayKind === "perpay"
                ? <Link href={perpayOrderHref(order.id)} className={ROW_ACTION}>{translate("perpay.owner.title")}</Link>
                : fullyReversed(order) ? null : <button type="button" className={ROW_ACTION} onClick={() => { setNotice(""); setOpen(order); }}>
                {order.status === "credited" ? translate("settings.marketFinance.topupRecovery.reverse") : t("Handle", "处理")}
              </button>}
            </li>
          ))}
        </ul>
      ) : null}
      {open ? (
        <MarketFinanceTopupOwnerActionDialog
          action={open.status === "credited" ? "reverse" : "credit"} topup={open} allowCancel={open.status !== "credited"}
          onClose={() => setOpen(null)}
          onDone={async (message) => {
            setOpen(null);
            setNotice(message);
            await Promise.all([load(), onChanged().catch(() => {})]);
          }}
        />
      ) : null}
    </section>
  );
}
