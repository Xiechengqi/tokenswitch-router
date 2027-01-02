"use client";

/* Platform balance.
 * Layout: balance and needs attention (only when something does) beside one
 * card to top up, redeem, send or sell → one activity list. Forms stay mounted
 * so a draft, a pasted code or a transfer under review survives switching.
 * Security, limits and corrections are fixed rules enforced by the server;
 * nothing here asks people to manage them. */

import { FinanceHoldNotice } from "@/components/market/market-wallet-balance-provider";
import { TokenReserveNote } from "@/components/wallet/token-reserve-note";
import * as React from "react";
import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { Button } from "@heroui/react";
import { ArrowRight, ArrowUpRight, CheckCircle2, Clock3, RefreshCw, WalletCards } from "lucide-react";
import { useAuth } from "@/components/auth/auth-provider";
import { AccountSectionHeader } from "@/components/dashboard/account-section";
import { MarketServiceDisputesList } from "@/components/dashboard/market-buyer-disputes-list";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { UnderlineTabs } from "@/components/common/underline-tabs";
import { useVoucherView } from "@/components/dashboard/voucher-market/voucher-controls";
import { BalanceErrandRow, useBalanceErrandState } from "@/components/market/balance-errand-row";
import { BuyersWaiting } from "@/components/market/alerts/demand";
import { WALLET_PRIMARY_BUTTON } from "@/components/market/wallet-primitives";
import { WalletTopupForm, WalletUsageNote } from "@/components/market/wallet-topup-form";
import { WalletVoucherRedeem } from "@/components/market/wallet-voucher-redeem";
import { WalletTransferPanel } from "@/components/dashboard/wallet-transfer-panel";
import { WalletBalanceHero } from "@/components/wallet/wallet-balance-hero";
import { useUpcoming, WalletUpcomingCharges } from "@/components/wallet/upcoming-charges";
import { WalletStatement } from "@/components/wallet/wallet-statement";
import { WalletLedger, unitsToDollarInput } from "@/components/wallet/wallet-ledger";
import { WalletOwnerAudit, WALLET_AUDIT_ID } from "@/components/wallet/wallet-owner-audit";
import { WalletPendingActions } from "@/components/wallet/wallet-pending-actions";
import { useWalletData } from "@/components/wallet/use-wallet-data";
import { MoneyError } from "@/components/wallet/money-error";
import { ApiError } from "@/lib/api";
import { voucherMarketHref, WALLET_ACTIONS_ID, WALLET_UPCOMING_HREF } from "@/lib/dashboard-nav";
import { clearBalanceErrand, saveBalanceErrand } from "@/lib/balance-errand";
import { subscribeMarketBalanceChanged } from "@/lib/market-balance-events";
import { issueCapacity, money, voucherSellQuote, type VoucherAccess } from "@/lib/market-vouchers";
import { getMarketWalletTopup, recheckMarketWalletTopup, type MarketWallet, type MarketWalletTopup } from "@/lib/market-wallet-api";
import { safeMarketReturnPath } from "@/lib/market-wallet-money";
import { linkedTopupUnits, walletAmountPath, walletTopupNeeds } from "@/lib/wallet-topup";
import { walletTaskTab } from "@/lib/wallet-view";
import { pendingTransferQuote } from "@/lib/wallet-policy-api";

export { WalletActionButton } from "@/components/market/wallet-topup-form";

type TransferPrefill = { email: string; amount: string } | null;
type WalletTab = "topup" | "redeem" | "send" | "sell";
const TABS_ID = "wallet-actions";

/** Brings the action card into view; links, the navbar and the ledger land here. */
const focusActions = (tab?: WalletTab) => {
  const card = document.getElementById(WALLET_ACTIONS_ID);
  card?.scrollIntoView({ block: "start", behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  const target = tab ? document.getElementById(`${TABS_ID}-tab-${tab}`) : card;
  target?.focus({ preventScroll: true });
};

function WalletSellPanel({ version }: { version: number }) {
  const { t, locale } = useLocaleText();
  // The policy read includes the public pricing and trading flag (outflowsOpen)
  // alongside the user's issue limit, without downloading the shop's listings.
  const { data, error, loading, retry } = useVoucherView<VoucherAccess>("policy", version);
  if (loading) return <p role="status" className="text-sm text-slate-600">{t("common.loading")}</p>;
  if (error || !data) return (
    <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
      {t("walletPage.sell.error")}
      <Button variant="outline" size="sm" className="h-9" onPress={retry}>{t("common.retry")}</Button>
    </div>
  );
  const { budget, belowMinimum, canSell, tokenReserve } = issueCapacity(data);
  return (
    <div className="grid min-w-0 gap-3 text-sm leading-6 text-slate-600">
      <BuyersWaiting market="voucher" version={version} />
      <p>{t("walletPage.sell.intro")}</p>
      <p className="flex flex-wrap items-baseline gap-x-2">
        {t("walletPage.sell.balance")}
        <strong className="break-all text-xl font-semibold tabular-nums text-slate-900">{money(budget)}</strong>
      </p>
      <TokenReserveNote reserve={tokenReserve} />
      {data.outflowsOpen
        ? <p>{t("walletPage.sell.quote", voucherSellQuote(data.pricing, locale))}</p>
        : <p role="status">{t("walletPage.sell.closed")}</p>}
      {belowMinimum && <p className="text-amber-800">{t("walletPage.sell.minimum")}</p>}
      {canSell && (
        <Link href={voucherMarketHref({ view: "selling" })} className={`${WALLET_PRIMARY_BUTTON} focus-visible:outline-offset-[-2px] sm:justify-self-start`}>
          {t("walletPage.sell.action")}<ArrowRight className="size-4" aria-hidden />
        </Link>
      )}
    </div>
  );
}

/** `rememberKey` keeps the latest balance for the next visit to paint at once. */
export function PlatformWalletPanel({ initialWallet, initialWalletFresh, rememberKey }: {
  initialWallet: MarketWallet;
  initialWalletFresh: boolean;
  rememberKey?: string;
}) {
  const { session } = useAuth();
  const { t } = useLocaleText();
  const params = useSearchParams();
  const actorId = session?.user?.id || "";
  const isOwner = session?.canManageFinance === true;
  const data = useWalletData(actorId, initialWallet, rememberKey);
  const { wallet } = data;
  const upcoming = useUpcoming();
  const errandState = useBalanceErrandState(wallet.availableUnits, upcoming);

  const linkedTask = params.get("task");
  const linkedTab = walletTaskTab(linkedTask);
  // After a reload, a transfer whose result is still unknown comes first.
  const [unsettled] = React.useState(() => !!actorId && !!pendingTransferQuote(actorId));
  const [tab, setTab] = React.useState<WalletTab>(linkedTab ?? (unsettled ? "send" : "topup"));
  const [prefill, setPrefill] = React.useState<TransferPrefill>(null);
  const [formBusy, setFormBusy] = React.useState(false);
  // A transfer under review: changing its prefill would drop the quote.
  const [transferBusy, setTransferBusy] = React.useState(false);
  const [refreshError, setRefreshError] = React.useState("");

  React.useEffect(() => { if (unsettled) focusActions(); }, [unsettled]);
  // Links from notifications and other pages land on the matching card.
  React.useEffect(() => {
    if (linkedTab) { setTab(linkedTab); focusActions(linkedTab === "redeem" ? linkedTab : undefined); }
    if (linkedTask === "audit" && isOwner) document.getElementById(WALLET_AUDIT_ID)?.scrollIntoView({ block: "start" });
  }, [linkedTask, linkedTab, isOwner]);

  // Returning from checkout: follow that order until it settles.
  const returnedTopupId = params.get("topup");
  const [returnedTopup, setReturnedTopup] = React.useState<MarketWalletTopup | null>(null);
  const [returnPath, setReturnPath] = React.useState<string | null>(null);
  const fresh = initialWalletFresh || data.ready;
  const { errand, forUpcoming, covered } = errandState;
  // This page already shows the current schedule. Never prefill from its saved snapshot.
  React.useEffect(() => {
    if (fresh && forUpcoming && covered) clearBalanceErrand(actorId, WALLET_UPCOMING_HREF);
  }, [actorId, fresh, forUpcoming, covered]);
  // A link that names its own errand wins over an older one saved by a checkout.
  const showErrand = !!errand && !forUpcoming && (!returnPath || returnPath === errand.returnPath);
  // Read the link once. Next also publishes our own replaceState updates to useSearchParams.
  const [goal, setGoal] = React.useState(() => ({
    request: 0, shortfall: linkedTopupUnits(params.get("amount")), target: null as bigint | null,
  }));
  const { target, goalNeedMinor, needMinor } = walletTopupNeeds({
    goal, availableUnits: wallet.availableUnits, fresh, errand: showErrand ? errand : null,
  });
  React.useEffect(() => {
    if (target === null) return;
    // Pin the first server balance plus the shortfall. Retire the goal once met.
    if (goal.shortfall !== null || !goalNeedMinor) {
      setGoal({ request: goal.request, shortfall: null, target: goalNeedMinor ? target : null });
    }
    const path = walletAmountPath(new URL(window.location.href), goalNeedMinor);
    if (path) window.history.replaceState(window.history.state, "", path);
  }, [goal, target, goalNeedMinor]);
  const { reload } = data;
  // Redeeming a voucher (here or in the navbar dialog) credits the balance.
  React.useEffect(() => {
    if (!actorId) return;
    return subscribeMarketBalanceChanged(actorId, () => void reload().catch(() => {}));
  }, [actorId, reload]);
  React.useEffect(() => {
    let saved: string | null = null;
    try {
      if (returnedTopupId) {
        const key = `marketWalletReturnTo:${returnedTopupId}`;
        saved = safeMarketReturnPath(window.sessionStorage.getItem(key)) ?? safeMarketReturnPath(window.localStorage.getItem(key));
      }
    } catch {
      // Storage is optional; the wallet works without it.
    }
    // Once a settled order leaves the address, keep the way back it had.
    setReturnPath((previous) => safeMarketReturnPath(params.get("returnTo")) ?? saved ?? previous);
  }, [params, returnedTopupId]);
  React.useEffect(() => {
    if (!returnedTopupId) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The buyer just paid or left checkout: ask for a fresh check once.
    void recheckMarketWalletTopup(returnedTopupId).catch(() => {});
    const poll = async () => {
      try {
        const order = await getMarketWalletTopup(returnedTopupId);
        if (!active) return;
        setReturnedTopup(order);
        data.replaceTopup(order);
        const state = order.buyerView?.state;
        const settled = state ? state === "credited" || state === "closed" : ["credited", "expired", "cancelled"].includes(order.status);
        if (settled) {
          try { window.localStorage.removeItem(`marketWalletReturnTo:${returnedTopupId}`); } catch { /* optional */ }
          if (order.status === "credited") await reload().catch(() => {});
          // Drop the order from the address: a refresh or a later visit to
          // this URL would otherwise report the same old order again.
          const url = new URL(window.location.href);
          url.searchParams.delete("topup");
          url.searchParams.delete("cancelled");
          window.history.replaceState(window.history.state, "", `${url.pathname}${url.search}${url.hash}`);
          return;
        }
      } catch (cause) {
        if (!active) return;
        // A rejected order id is final; transient failures keep following.
        if (cause instanceof ApiError && cause.status < 500 && cause.status !== 429) return;
      }
      if (active) timer = setTimeout(poll, 5_000);
    };
    void poll();
    return () => { active = false; if (timer) clearTimeout(timer); };
  }, [returnedTopupId]);

  const rememberVoucherErrand = () => {
    if (!actorId || target === null || !goalNeedMinor) return;
    saveBalanceErrand(actorId, {
      kind: "balance",
      requiredUnits: String(target),
      returnPath: returnPath ?? WALLET_UPCOMING_HREF,
    });
  };
  const refresh = () => {
    setRefreshError("");
    void reload().catch(() => setRefreshError(t("walletPage.refreshFailed")));
  };
  const credited = returnedTopup?.status === "credited";
  // A closed order needs no banner: nothing more will happen to it, and the
  // ledger lists it.
  const returnedState = returnedTopup
    ? returnedTopup.buyerView?.state ?? (credited ? "credited" : ["expired", "cancelled"].includes(returnedTopup.status) ? "closed" : "confirming")
    : null;
  const showReturned = returnedState !== null && returnedState !== "closed";
  const onRedeem = () => { setTab("redeem"); focusActions("redeem"); };
  const tabs = [
    { id: "topup" as const, label: t("walletPage.topupLabel") },
    { id: "redeem" as const, label: t("walletPage.tab.redeem") },
    { id: "send" as const, label: t("walletPage.tab.send") },
    { id: "sell" as const, label: t("walletPage.tab.sell") },
  ];
  const panel = (id: WalletTab) => ({
    id: `${TABS_ID}-panel-${id}`,
    role: "tabpanel" as const,
    "aria-labelledby": `${TABS_ID}-tab-${id}`,
    hidden: tab !== id,
    className: "grid min-w-0 gap-4",
  });

  return (
    <div className="grid w-full min-w-0 gap-6">
      <AccountSectionHeader
        icon={WalletCards}
        title={t("account.nav.wallet")}
        hint={t("marketWallet.subtitle")}
        actions={(
          <Button variant="outline" size="sm" isDisabled={formBusy} onPress={refresh}>
            <RefreshCw className="size-4" aria-hidden="true" />{t("common.reload")}
          </Button>
        )}
      />

      <FinanceHoldNotice />
      {showReturned || returnPath || showErrand ? (
        <div role="status" aria-live="polite" className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card px-4 py-3 text-sm">
          {showReturned ? (
            <span className="flex items-center gap-2">
              {credited ? <CheckCircle2 className="size-4 text-emerald-700" aria-hidden="true" /> : <Clock3 className="size-4 text-muted-foreground" aria-hidden="true" />}
              {t(`walletPage.topupState.${returnedState}`)}
            </span>
          ) : <span />}
          {showErrand ? (
            <BalanceErrandRow state={errandState} framed={false} />
          ) : returnPath ? (
            <Link href={returnPath} className="inline-flex min-h-11 items-center whitespace-nowrap font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring">
              {t(credited ? "walletPage.returnedToMarket" : "walletPage.returnWhilePending")}<ArrowUpRight className="ml-1 size-4" aria-hidden="true" />
            </Link>
          ) : null}
        </div>
      ) : null}
      {refreshError || data.error ? <p role="alert" className="rounded-xl border border-destructive/30 bg-destructive/5 px-4 py-3 text-sm text-destructive"><MoneyError>{refreshError || data.error}</MoneyError></p> : null}

      <div className="grid min-w-0 gap-6 lg:grid-cols-[0.9fr_1.1fr] lg:items-start">
        <div className="grid min-w-0 gap-6">
          <WalletBalanceHero wallet={wallet} onRedeem={onRedeem} />
          <WalletUpcomingCharges plan={upcoming.plan} redeemableVoucherUnits={wallet.redeemableVoucherUnits}
            onRedeem={onRedeem} onTopup={(shortfallUnits) => {
            setGoal((prev) => ({ request: prev.request + 1, shortfall: BigInt(shortfallUnits), target: null }));
            setTab("topup");
            focusActions();
          }} />
          <WalletPendingActions
            topups={data.topups}
            awaitingReturns={data.awaitingReturns}
            voucherOrders={wallet.pendingVoucherOrders ?? 0}
            onChanged={reload}
            onTopupChanged={data.replaceTopup}
            auditHref={isOwner ? `#${WALLET_AUDIT_ID}` : undefined}
          />
        </div>

        <section
          id={WALLET_ACTIONS_ID}
          tabIndex={-1}
          aria-label={t("walletPage.actions")}
          className="grid min-w-0 scroll-mt-20 gap-5 rounded-2xl border border-border bg-card p-5 shadow-md outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring sm:p-6"
        >
          <UnderlineTabs idPrefix={TABS_ID} ariaLabel={t("walletPage.actions")} items={tabs} value={tab} onChange={setTab} />
          <div {...panel("topup")}>
            <WalletTopupForm
              wallet={wallet}
              topups={data.topups}
              ready={data.ready}
              active={tab === "topup"}
              returnPath={goalNeedMinor && target === null ? null : returnPath}
              forOrder={false}
              needMinor={needMinor}
              request={goal.request}
              onBusyChange={setFormBusy}
              onOrderCreated={data.replaceTopup}
              onReload={reload}
              onNavigate={rememberVoucherErrand}
              voucherLink={false}
            />
            <WalletUsageNote onNavigate={() => { setTab("sell"); focusActions(); }} />
          </div>
          <div {...panel("redeem")}>
            {actorId ? <WalletVoucherRedeem actor={actorId} embedded onNavigate={rememberVoucherErrand} /> : null}
          </div>
          <div {...panel("send")}>
            {prefill ? (
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-slate-300 bg-slate-50 px-3 py-2">
                <p className="min-w-0 break-all text-sm text-slate-700">{t("walletTransfer.returnTo", { email: prefill.email })}</p>
                <Button size="sm" variant="ghost" className="h-9 shrink-0" isDisabled={transferBusy} onPress={() => setPrefill(null)}>{t("common.cancel")}</Button>
              </div>
            ) : null}
            {actorId && <WalletTransferPanel
              key={`${actorId}:${prefill?.email ?? ""}:${prefill?.amount ?? ""}`}
              actor={actorId}
              embedded
              inlineConfirmation
              initialRecipient={prefill?.email}
              initialAmount={prefill?.amount}
              walletVersion={wallet.version}
              onBusyChange={setTransferBusy}
              onTransferred={reload}
            />}
          </div>
          <div {...panel("sell")}>
            {tab === "sell" && actorId && <WalletSellPanel key={actorId} version={wallet.version} />}
          </div>
        </section>
      </div>

      {isOwner ? <WalletOwnerAudit onChanged={reload} /> : null}
      {wallet.hasWalletActivity && <WalletStatement version={wallet.version} held={wallet.heldUnits !== "0"} />}
      {wallet.canTopup || wallet.hasWalletActivity ? (
        <WalletLedger
          topups={data.topups}
          transactions={data.transactions}
          hasMoreTopups={!!data.topupCursor}
          hasMoreTransactions={!!data.transactionCursor}
          loadMore={data.loadMore}
          onSendBack={transferBusy ? undefined : (email, amountUnits) => { setPrefill({ email, amount: unitsToDollarInput(amountUnits) }); setTab("send"); focusActions(); }}
        />
      ) : null}
      {wallet.hasWalletActivity ? <MarketServiceDisputesList key={actorId} side="buyer" refresh={wallet} /> : null}
    </div>
  );
}
