"use client";

/* Owner lookup of one user's wallet, seller earnings and recent activity. */

import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2, Search } from "lucide-react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { getMarketFinanceTopups, lookupMarketFinanceUser, type MarketFinanceTopup, type MarketFinanceUserLookup } from "@/lib/market-wallet-api";
import { financeDeskHref, perpayOrderHref } from "@/lib/finance-navigation";
import { fullyReversed, reversalForm } from "@/lib/topup-reversal";
import { MarketFinanceTopupOwnerActionDialog } from "@/components/settings/market-finance-topup-owner-actions";
import { incomeText } from "@/lib/earning-settlement";
import { ownerHoldHref } from "@/lib/market-todos";
import { formatMinorUsd, formatWalletUnits } from "@/lib/market-wallet-money";
import { paymentTokenLabel } from "@/lib/market-payment-tokens";
import { ledgerEntryKey } from "@/lib/wallet-ledger";
import { codeLabel, OwnerField, ownerDateText, ownerErrorText } from "@/components/settings/market-finance-shared";

const HEADING = "text-xs font-semibold uppercase tracking-wide text-slate-500";

export function MarketFinanceUserLookup({ refreshKey }: { refreshKey: number }) {
  const { locale, t } = useLocaleText();
  const [email, setEmail] = React.useState("");
  const [search, setSearch] = React.useState<{ email: string } | null>(null);
  const [result, setResult] = React.useState<MarketFinanceUserLookup | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [notice, setNotice] = React.useState("");
  const [reverseTarget, setReverseTarget] = React.useState<MarketFinanceTopup | null>(null);
  const openReversal = async (id: string) => {
    setBusy(true); setNotice(""); setError("");
    try {
      const [order] = (await getMarketFinanceTopups(undefined, id)).items;
      if (order?.id === id && reversalForm(order).canReverse) setReverseTarget(order);
      else setError(t("settings.marketFinance.owner.conflict"));
    } catch (cause) {
      setError(ownerErrorText(t, cause));
    } finally { setBusy(false); }
  };
  const units = (raw: string) => formatWalletUnits(raw, "$", locale);
  const isZero = (raw: string) => { try { return BigInt(raw) === 0n; } catch { return false; } };

  const holds = result ? incomeText(locale, t, 0).holds(result.earningHolds, 0) : [];

  React.useEffect(() => {
    if (!search) return;
    let active = true;
    setBusy(true);
    setError("");
    lookupMarketFinanceUser(search.email).then(next => { if (active) setResult(next); }).catch(cause => {
      if (!active) return;
      setResult(null);
      setError(cause instanceof ApiError && cause.status === 404 ? t("settings.marketFinance.lookup.notFound") : ownerErrorText(t, cause));
    }).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [search, refreshKey, t]);

  const submit = (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy || !email.trim()) return;
    setNotice("");
    setResult(null);
    setSearch({ email: email.trim() });
  };

  return (
    <section className="grid min-w-0 gap-3" aria-labelledby="market-finance-lookup-title">
      <div className="flex min-w-0 items-center gap-1">
        <h4 id="market-finance-lookup-title" className="text-sm font-semibold">{t("settings.marketFinance.lookup.title")}</h4>
        <InfoHint>{t("settings.marketFinance.lookup.note")}</InfoHint>
      </div>
      <form className="flex min-w-0 flex-col gap-2 sm:flex-row sm:items-end" onSubmit={(event) => void submit(event)}>
        <OwnerField className="flex-1" inputClassName="h-9" type="email" label={t("settings.marketFinance.lookup.email")} value={email} onChange={(event) => setEmail(event.target.value)} maxLength={320} placeholder="buyer@example.com" />
        <Button type="submit" variant="outline" className="h-9 whitespace-nowrap" isDisabled={busy || !email.trim()}>
          {busy ? <Loader2 className="size-4 animate-spin" aria-hidden="true" /> : <Search className="size-4" aria-hidden="true" />}
          {t("settings.marketFinance.lookup.search")}
        </Button>
      </form>
      <div aria-live="polite" className="grid gap-3">
        {error ? <Alert status="danger"><MoneyError>{error}</MoneyError></Alert> : null}
        {notice ? <Alert status="success">{notice}</Alert> : null}
        {result ? (
          <div className="grid min-w-0 gap-4 rounded-2xl border border-border bg-card p-4 shadow-sm">
            <div className="min-w-0">
              <p className="break-all font-medium">{result.email}</p>
              <p className="break-all font-mono text-xs text-muted-foreground">{result.userId}</p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2">
              {([
                ["settings.marketFinance.lookup.wallet", [["settings.marketFinance.lookup.posted", result.wallet.postedUnits],
                  ["settings.marketFinance.lookup.held", result.wallet.heldUnits], ["settings.marketFinance.lookup.available", result.wallet.availableUnits]]],
                ["settings.marketFinance.lookup.provider", [["earningSettlement.pending", result.provider.pendingUnits],
                  ["earningSettlement.restricted", result.provider.restrictedUnits], ["earningSettlement.credited", result.provider.creditedUnits]]],
              ] as const).map(([title, rows]) => (
                <div key={title} className="grid content-start gap-2 rounded-xl bg-muted/50 p-3">
                  <h5 className={HEADING}>{t(title)}</h5>
                  <dl className="grid gap-1 text-xs">
                    {rows.map(([key, value]) => (
                      <div key={key} className="flex justify-between gap-3"><dt className="text-muted-foreground">{t(key)}</dt><dd className="font-medium tabular-nums">{units(value)}</dd></div>
                    ))}
                  </dl>
                </div>
              ))}
            </div>
            <div className="grid gap-4 lg:grid-cols-2">
              <div className="grid content-start gap-2">
                <h5 className={HEADING}>{t("settings.marketFinance.lookup.transactions")}</h5>
                {result.transactions.length ? <ul className="grid gap-1">{result.transactions.slice(0, 20).map((entry) => (
                  <li key={entry.id} className="flex min-w-0 justify-between gap-2 rounded-lg bg-muted/40 px-2 py-1.5 text-xs">
                    <span className="min-w-0">
                      <span className="font-medium">{t(ledgerEntryKey(entry.kind))}</span>
                      <span className="text-muted-foreground"> · {ownerDateText(entry.createdAt, locale)}</span>
                    </span>
                    <span className="shrink-0 tabular-nums">{isZero(entry.deltaUnits) && !isZero(entry.heldDeltaUnits)
                      ? t("settings.marketFinance.lookup.heldDelta", { amount: units(entry.heldDeltaUnits) })
                      : units(entry.deltaUnits)}</span>
                  </li>
                ))}</ul> : <p className="text-xs text-muted-foreground">{t("settings.marketFinance.lookup.none")}</p>}
              </div>
              <div className="grid content-start gap-2">
                <h5 className={HEADING}>{t("settings.marketFinance.lookup.topups")}</h5>
                {result.topups.length ? <ul className="grid gap-1">{result.topups.slice(0, 20).map((order) => (
                  <li key={order.id} className="flex min-w-0 flex-wrap justify-between gap-2 rounded-lg bg-muted/40 px-2 py-1.5 text-xs">
                    <span className="min-w-0"><span className="font-medium tabular-nums">{formatMinorUsd(order.amountMinor)}</span> <span className="text-muted-foreground">· {ownerDateText(order.createdAt, locale)}{order.paymentTokenId ? ` · ${paymentTokenLabel(order.paymentTokenId).label}` : ""}</span></span>
                    <span className="flex flex-wrap items-center gap-2">
                      {fullyReversed(order) ? t("settings.marketFinance.topupRecovery.fullyReversed") : codeLabel(t, "marketWallet.status.", order.status)}
                      {order.correctionOrderId && !order.perpay && <a className="inline-flex h-9 items-center text-accent hover:underline" href={financeDeskHref("cases", order.correctionOrderId)}>{t("walletPage.viewCorrection")}</a>}
                      {order.perpay ? <a className="inline-flex h-9 items-center text-accent hover:underline" href={perpayOrderHref(order.id)}>{t("perpay.owner.title")}</a>
                      : reversalForm(order).canReverse ? <Button size="sm" variant="outline" className="h-9 whitespace-nowrap" isDisabled={busy} onPress={() => void openReversal(order.id)}>
                        {t("settings.marketFinance.topupRecovery.reverse")}
                      </Button> : null}
                    </span>
                  </li>
                ))}</ul> : <p className="text-xs text-muted-foreground">{t("settings.marketFinance.lookup.none")}</p>}
              </div>
            </div>
            <div className="grid gap-2">
              <h5 className={HEADING}>{t("settings.marketFinance.lookup.holds")}</h5>
              {holds.length ? <ul className="grid gap-1">{holds.map((hold) => {
                const href = ownerHoldHref(hold);
                return (
                  <li key={`${hold.reasonKind}:${hold.reasonRef}`} className="flex min-w-0 flex-wrap justify-between gap-2 rounded-lg bg-muted/40 px-2 py-1.5 text-xs">
                    {href ? <a className="min-w-0 break-words text-accent hover:underline" href={href}>{hold.title}</a> : <span className="min-w-0 break-words">{hold.title}</span>}
                    <span className="tabular-nums">{units(hold.heldUnits)}</span>
                  </li>
                );
              })}</ul> : <p className="text-xs text-muted-foreground">{t("settings.marketFinance.lookup.none")}</p>}
            </div>
          </div>
        ) : null}
      </div>
      <MarketFinanceTopupOwnerActionDialog
        action={reverseTarget ? "reverse" : null}
        topup={reverseTarget}
        onClose={() => setReverseTarget(null)}
        onDone={async (message) => {
          setNotice(message);
          setReverseTarget(null);
          if (result) setSearch({ email: result.email });
        }}
      />
    </section>
  );
}
