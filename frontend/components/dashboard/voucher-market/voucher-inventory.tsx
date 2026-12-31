"use client";
import { MoneyError } from "@/components/wallet/money-error";
import { TokenReserveNote } from "@/components/wallet/token-reserve-note";
import * as React from "react";
import { Button } from "@heroui/react";
import { Plus, Wallet } from "lucide-react";
import { MarketRefreshButton } from "../market-refresh-button";
import { SellerSteps } from "@/components/market/seller-steps";
import { useLocaleText } from "@/components/i18n/locale-provider";
import {
  faceLabel,
  issueCapacity,
  money,
  voucherPrice,
  voucherSellerStep,
  voucherSellerText,
  type Listing,
  type ListingHiddenReason,
  type VoucherAccess,
  type VoucherPaymentProfile,
  type VoucherSellerRecord,
} from "@/lib/market-vouchers";
import { cn } from "@/lib/utils";
import type { VoucherText } from "@/lib/voucher-text";
import {
  actionButton,
  errorLine,
  heading,
  useVoucherList,
  useVoucherView,
  useVText,
  type Actions,
} from "./voucher-controls";
import { VoucherCardGrid } from "./voucher-cards";
import {
  IssueDialog,
  PaymentDialog,
} from "./voucher-selling-dialogs";

/** Why buyers cannot see a price tier; null means it is on sale. */
const hiddenText: Record<ListingHiddenReason, [string, string]> = {
  empty: ["No stock left", "库存为 0"],
  closed: ["Market paused", "市场暂停新交易"],
  unverified: ["Email not verified", "账户邮箱未验证"],
  suspended: ["Selling suspended", "出售资格已暂停"],
  overdue: ["A paid order is overdue", "有逾期未处理的已付款订单"],
  rate: ["Sales are paused because the exchange rate hasn't updated. They'll resume automatically when it updates.", "汇率没有更新，暂停出售，更新后自动恢复"],
};
const amberNote =
  "rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800";

export function HiddenListing({ listing, trading, t }: { listing: Listing; trading: boolean; t: VoucherText }) {
  const reason = !trading && listing.hiddenReason === "rate" ? "closed" : listing.hiddenReason;
  return reason ? (
    <li className="tabular-nums">
      {faceLabel(listing.faceMinor)} · {voucherPrice(listing.effectiveBps, t)} ·{" "}
      {t(`${listing.stock} card(s)`, `${listing.stock} 张`)} — {t(...hiddenText[reason])}
    </li>
  ) : null;
}

type Dialog =
  | { kind: "issue"; face?: number; quantity?: number }
  | { kind: "payment"; then?: Dialog };

/**
 * Selling, card by card: issue from the balance (optionally listing at once),
 * then select cards to list, reprice, withdraw, export or redeem. Cards at
 * the same face value and price make one offer in the shop. Payment details
 * live in one seller-wide setup.
 */
export function VoucherInventory({
  access,
  hasOrders,
  work,
  orderFilter,
  onClearFilter,
}: {
  access: VoucherAccess;
  hasOrders: boolean | undefined;
  work: Actions;
  orderFilter: string;
  onClearFilter: () => void;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  const payment = useVoucherView<{ payment: VoucherPaymentProfile | null; hasCards?: boolean; sellerRecord?: VoucherSellerRecord }>(
    "paymentProfile",
    work,
  );
  const own = useVoucherList<Listing>("myListings", work);
  const profile = payment.data?.payment ?? null;
  const [dialog, setDialog] = React.useState<Dialog | null>(null);
  /** The dialog to reopen once a just-saved payment setup has been read back:
   * opening it sooner would show it without one. */
  const [after, setAfter] = React.useState<Dialog | null>(null);
  const capacity = issueCapacity(access);
  const listings = own.items;
  // Tiers buyers cannot see though they hold stock (an empty one is just sold out).
  const hidden = listings.filter(
    (l) => l.hiddenReason && l.hiddenReason !== "empty",
  );

  // A link to a card's order lands here; close whatever was open.
  React.useEffect(() => {
    setDialog(null);
    setAfter(null);
  }, [orderFilter]);

  React.useEffect(() => {
    if (!after || !profile || payment.loading) return;
    setDialog(after);
    setAfter(null);
  }, [after, profile, payment.loading]);

  const open = (next: Dialog) => {
    work.setError("");
    setDialog(next);
  };
  const cancel = () => {
    work.setError("");
    setDialog(null);
  };
  const ready = !!payment.data && !payment.loading && !own.loading;
  const checking = !payment.data && payment.loading || !payment.data?.hasCards && hasOrders === undefined;
  const step = orderFilter || listings.length ? null : voucherSellerStep(payment.data?.hasCards, hasOrders, !!profile);
  const canList = !!profile && access.outflowsOpen;
  const canIssue = ready && !work.busy && !capacity.belowMinimum;
  const issue = () => open({ kind: "issue" });
  const setupButton = (
    <Button size="sm" variant={step === 0 ? "primary" : "outline"} className="h-9 min-w-0 max-w-full shrink justify-self-start"
      isDisabled={!payment.data || work.busy} onPress={() => open({ kind: "payment" })}>
      <Wallet className="size-4 shrink-0" aria-hidden />
      {step === 0 ? t("Set up a payment account", "设置收款账户") : t("Payment setup", "收款设置")}
      {profile ? (
        <span className="min-w-0 max-w-[9rem] truncate font-normal text-slate-500">· {profile.method} {profile.currency}</span>
      ) : payment.data && step === null ? (
        <span className="font-normal text-amber-700">· {t("not set", "未设置")}</span>
      ) : null}
    </Button>
  );
  const issueButton = (
    <Button size="sm" variant={listings.length || step === 0 ? "outline" : "primary"} className="h-9 shrink-0"
      isDisabled={!canIssue || (step !== null && !canList)} onPress={issue}>
      <Plus className="size-4" aria-hidden />
      {step === null ? t("Issue cards", "制卡") : t("Issue and list", "制卡并挂售")}
    </Button>
  );

  return (
    <section aria-labelledby="voucher-stock" className="grid min-w-0 gap-3">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h2 id="voucher-stock" className={heading}>
          {t("Inventory", "库存")}
        </h2>
        <span className="whitespace-nowrap text-xs text-slate-500">
          {t("Available to issue", "可制卡余额")}{" "}
          <span className="font-medium tabular-nums text-slate-700">
            {money(capacity.budget)}
          </span>
        </span>
        {!checking && step === null && (
          <div className="ml-auto flex min-w-0 flex-wrap items-center gap-2">
            {setupButton}
            {issueButton}
            <MarketRefreshButton busy={work.busy} onRefresh={work.refresh} label={t("Refresh", "刷新")} />
          </div>
        )}
      </div>

      <TokenReserveNote reserve={capacity.tokenReserve} />
      {payment.data?.sellerRecord ? (
        <p className="text-xs leading-5 tabular-nums text-slate-600">
          {voucherSellerText(payment.data.sellerRecord, translate).inventory}
        </p>
      ) : null}
      {!access.outflowsOpen ? (
        <p role="status" className={amberNote}>
          {t(
            "Wallet transfers are paused: listing and repricing wait until they resume. You can still issue, withdraw, view or redeem unused cards.",
            "钱包暂停转出：挂售和改价需等恢复后进行；仍可制卡、撤回、查看或兑回未使用的卡片。",
          )}
        </p>
      ) : null}

      {payment.error || own.error ? (
        <div
          role="alert"
          className={cn(
            errorLine,
            "flex flex-wrap items-center justify-between gap-2",
          )}
        >
          <span className="min-w-0 break-words">
            <MoneyError>{payment.error || own.error}</MoneyError>
          </span>
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            onPress={() => {
              payment.retry();
              void own.load();
            }}
          >
            {t("Retry", "重试")}
          </Button>
        </div>
      ) : null}

      {hidden.length ? (
        <div role="status" className={cn(amberNote, "grid gap-1")}>
          <span className="font-medium">
            {t(
              "Some cards on sale are hidden from buyers:",
              "以下挂售暂时对买家不可见：",
            )}
          </span>
          <ul className="grid gap-0.5 text-xs">
            {hidden.map((listing) => (
              <HiddenListing key={listing.id} listing={listing} trading={access.outflowsOpen} t={t} />
            ))}
          </ul>
        </div>
      ) : null}

      {checking ? (
        <p role="status" className="text-sm text-slate-600">{t("Loading…", "加载中…")}</p>
      ) : step !== null ? (
        <SellerSteps current={step} steps={[
          {
            title: t("Buyers pay directly into your account", "买家直接付款到你的收款账户"),
            content: setupButton,
          },
          {
            title: t("Turn your balance into vouchers and set a price", "用平台余额制卡，自己定价"),
            content: <>
              {capacity.belowMinimum && (
                <p className="text-xs leading-5 text-amber-800">
                  {t("You need at least $1 available to issue a card.", "可制卡余额不足，最低 $1 才能制卡。")}
                </p>
              )}
              <div className="flex flex-wrap gap-2">
                {issueButton}
                {!canList && (
                  <Button size="sm" variant="ghost" className="h-9" isDisabled={!canIssue} onPress={issue}>
                    {t("Issue without listing", "仅制卡")}
                  </Button>
                )}
              </div>
            </>,
          },
          {
            title: t("Verify payment before releasing the cards", "买家付款后，核实到账再确认交卡"),
            content: (
              <p className="text-xs leading-5 text-slate-600">
                {t("Check your own account. A screenshot alone isn’t proof of payment. A handler on this site decides disputes.",
                  "不要只看截图，以自己账户到账为准。有争议由本站处理人裁决。")}
              </p>
            ),
          },
        ]} />
      ) : (
        <VoucherCardGrid
          mode="selling"
          work={work}
          orderFilter={orderFilter}
          onClearFilter={onClearFilter}
          access={access}
          profile={profile}
          listings={listings}
          onNeedPayment={() => open({ kind: "payment" })}
        />
      )}

      {dialog?.kind === "issue" ? (
        <IssueDialog
          access={access}
          work={work}
          listings={listings}
          profile={profile}
          initialFace={dialog.face}
          initialQuantity={dialog.quantity}
          onSetUpPayment={(choice) =>
            open({ kind: "payment", then: { kind: "issue", ...choice } })
          }
          onCancel={cancel}
          onDone={() => setDialog(null)}
        />
      ) : null}
      {dialog?.kind === "payment" ? (
        <PaymentDialog
          work={work}
          profile={profile}
          listings={listings}
          onCancel={() => (dialog.then ? open(dialog.then) : cancel())}
          onDone={() => {
            setDialog(null);
            setAfter(dialog.then ?? null);
          }}
        />
      ) : null}
    </section>
  );
}
