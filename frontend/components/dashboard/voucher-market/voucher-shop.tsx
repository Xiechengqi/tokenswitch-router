"use client";
/* Voucher shop: anyone can browse; buying needs a signed-in account.
 * States: loading · error · market closed · empty · listings · more pages.
 * Seller payment accounts are never listed. They appear on the order once the
 * buyer has reserved cards. */
import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { MarketRefreshButton } from "../market-refresh-button";
import { BalanceErrandRow, useBalanceErrandState } from "@/components/market/balance-errand-row";
import { AlertButton } from "@/components/market/alerts/alert-button";
import { MyAlerts } from "@/components/market/alerts/my-alerts";
import { useMarketAlerts } from "@/components/market/alerts/use-market-alerts";
import { Button, Modal } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ROUTER_OPEN_LOGIN_EVENT } from "@/components/dashboard/client-market/host-utils";
import {
  buyQuantityLimit,
  checkVoucherReservations,
  voucherBuyCommand,
  voucherCheckoutOrders,
  faceLabel,
  money,
  voucherPriceLine,
  pendingVoucherBuy,
  pendingVoucherBuys,
  voucherFaces,
  voucherMaxBatch,
  voucherPublicListings,
  voucherRead,
  voucherSellerText,
  type Listing,
  type PublicVoucherMarket,
  type VoucherBuy,
  type VoucherBuyerAllowance,
  type VoucherCheckout,
  type VoucherPricing,
} from "@/lib/market-vouchers";
import { sortVoucherListings, voucherErrandAlertCriteria, voucherErrandCoverage, type VoucherErrandCoverage } from "@/lib/market-voucher-errand";
import { shortfallMinor as walletShortfallMinor } from "@/lib/market-wallet-money";
import type { VoucherText } from "@/lib/voucher-text";
import { cn } from "@/lib/utils";
import {
  actionButton,
  chip,
  emptyState,
  errorLine,
  LoadMore,
  QuantityStepper,
  useClaimedError,
  useVoucherErrorText,
  useVText,
  type Actions,
} from "./voucher-controls";
import { VoucherListingCard } from "./voucher-card";

export const VOUCHER_CARD_GRID =
  "grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 md:grid-cols-3 xl:grid-cols-4";

export function VoucherRateNote({ market, t }: { market: PublicVoucherMarket; t: VoucherText }) {
  return market.trading && market.pricing.usdCnyRateMicros === null ? (
    <p role="status" className="text-xs text-slate-500">
      {t(
        "The USD/CNY rate hasn't updated. CNY vouchers are hidden for now and will reappear automatically when the rate updates.",
        "人民币汇率暂时没有更新，人民币卡密暂不显示，更新后自动恢复。",
      )}
    </p>
  ) : null;
}

/**
 * The listing as it is now, looked up by id, with the pricing it was read at.
 * `now` is null when it is sold out or taken down, "rate" when it is a CNY
 * listing off sale while the exchange rate is stale, and "unavailable" when it
 * is still listed but not open to buyers.
 */
async function currentListing(listing: Listing): Promise<{
  now: Listing | "rate" | "unavailable" | null;
  pricing: VoucherPricing;
}> {
  const market = await voucherPublicListings(0, "", listing.id);
  const { pricing } = market;
  const found = market.items.find((l) => l.id === listing.id);
  const staleRate =
    listing.currency === "CNY" && pricing.usdCnyRateMicros === null;
  if (found && found.stock > 0 && found.purchasable !== false)
    return { now: found, pricing };
  if (staleRate) return { now: "rate", pricing };
  return { now: found && found.stock > 0 ? "unavailable" : null, pricing };
}

/**
 * The listings for one face filter. A write reloads with "Loading…"; a pulse
 * (0 while hidden) reloads the first page silently, so stock, prices and new
 * listings show up without blanking the cards. After "Load more" the pulse
 * stops replacing the longer list.
 */
function useShopListings(face: number, revision: number, pulse: number) {
  const errorText = useVoucherErrorText();
  const [market, setMarket] = React.useState<PublicVoucherMarket | null>(null);
  const [error, setError] = React.useState("");
  const [loading, setLoading] = React.useState(true);
  /** "Load more" is reading the next page: the button stays, busy. */
  const [loadingMore, setLoadingMore] = React.useState(false);
  /** The cursor of the read that failed, so "Retry" continues from it. */
  const [failed, setFailed] = React.useState("");
  const generation = React.useRef(0);
  const inFlight = React.useRef(false);
  const pages = React.useRef(0);
  const shown = React.useRef(face);
  const load = React.useCallback(
    async (before = "", silent = false) => {
      if (silent && (inFlight.current || pages.current > 1)) return;
      const request = ++generation.current;
      inFlight.current = true;
      if (!silent) {
        if (before) setLoadingMore(true);
        else setLoading(true);
        setError("");
      }
      try {
        const page = await voucherPublicListings(face, before);
        if (request !== generation.current) return;
        setMarket((old) =>
          before && old
            ? { ...page, items: [...old.items, ...page.items] }
            : page,
        );
        pages.current = before ? pages.current + 1 : 1;
        if (silent) setError("");
      } catch (e) {
        if (request === generation.current && !silent) {
          setError(errorText(e));
          setFailed(before);
        }
      } finally {
        if (request === generation.current) {
          inFlight.current = false;
          if (!silent) {
            setLoading(false);
            setLoadingMore(false);
          }
        }
      }
    },
    [face, errorText],
  );
  React.useEffect(() => {
    // Only a new face filter blanks the cards; a write keeps them until the reload.
    if (shown.current !== face) {
      shown.current = face;
      setMarket(null);
    }
    pages.current = 0;
    void load();
    return () => {
      generation.current++;
      inFlight.current = false;
      setLoadingMore(false);
    };
  }, [face, load, revision]);
  const latest = React.useRef(load);
  latest.current = load;
  React.useEffect(() => {
    if (pulse) void latest.current("", true);
  }, [pulse]);
  return {
    market,
    error,
    loading,
    loadingMore,
    load,
    retry: () => void load(failed),
  };
}

export function VoucherShop({
  authed,
  work,
  onOrdered,
  onSell,
  mine,
  buyerAllowance,
}: {
  authed: boolean;
  work: Actions;
  onOrdered: (orderId: string) => void;
  /** Opens the Selling tab; absent when signed out. */
  onSell?: () => void;
  /**
   * The "Mine" tab, first in the value filter as in the Share and Client
   * shops: while selected, `view` (the buyer's orders and cards) replaces the
   * listings. `count` is the orders waiting for the buyer's payment.
   */
  mine?: {
    selected: boolean;
    count: number;
    onChange: (mine: boolean) => void;
    view: React.ReactNode;
  };
  /** The account-wide order allowance already read by the market; no extra request. */
  buyerAllowance?: VoucherBuyerAllowance;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  const voucherErrorText = useVoucherErrorText();
  const [face, setFace] = React.useState(0);
  const showMine = !!mine?.selected;
  // "Mine" stays mounted once opened, so its pages and filters survive a switch.
  const [visitedMine, setVisitedMine] = React.useState(showMine);
  React.useEffect(() => {
    if (showMine) setVisitedMine(true);
  }, [showMine]);
  const [buying, setBuying] = React.useState<Listing | null>(null);
  const [hasPendingBuy, setHasPendingBuy] = React.useState(false);
  const [receiptCheck, setReceiptCheck] = React.useState<"idle" | "checking" | "missing">("idle");
  const checkingReceipt = React.useRef(false);
  React.useEffect(() => {
    setHasPendingBuy(authed && pendingVoucherBuys(work.actor).length > 0);
  }, [authed, buying, work.actor, work.revision]);
  // The listings do not poll while "Mine" replaces them.
  const { market, error, loading, loadingMore, load, retry } = useShopListings(
    face,
    work.revision,
    showMine ? 0 : work.pulse,
  );
  const alerts = useMarketAlerts("voucher", { onAvailable: () => void load("", true) });
  const errandState = useBalanceErrandState();
  const missingMinor = errandState.errand && !errandState.covered && errandState.missingUnits
    ? walletShortfallMinor(errandState.missingUnits)
    : 0;
  const coverageMap = React.useMemo(() => {
    const map = new Map<string, VoucherErrandCoverage>();
    if (!missingMinor || !market) return map;
    for (const listing of market.items) {
      if (listing.mine || listing.purchasable === false || listing.priceMinor === null) continue;
      map.set(listing.id, voucherErrandCoverage(listing, missingMinor, market.pricing, buyerAllowance?.availableMinor));
    }
    return map;
  }, [missingMinor, market, buyerAllowance?.availableMinor]);
  const items = React.useMemo(
    () => market ? sortVoucherListings(market.items, market.pricing, coverageMap) : [],
    [market, coverageMap],
  );
  const anyCover = [...coverageMap.values()].some((coverage) => coverage.covers);
  const coverageTotalMinor = [...coverageMap.values()].reduce((sum, coverage) => sum + coverage.upToMinor, 0);
  const splitCovers = !anyCover && coverageTotalMinor >= missingMinor;
  // Only the whole list can say there is too little; the empty shop has its own button.
  const shortStock = !!missingMinor && !face && !loading && !!items.length && !market?.next && coverageTotalMinor < missingMinor;
  const voucherCriteria = voucherErrandAlertCriteria(missingMinor || face);
  const reminder = voucherCriteria === null ? null : (
    <AlertButton market="voucher" criteria={voucherCriteria} alerts={alerts} />
  );
  const faces = [0, ...voucherFaces];

  const buy = (listing: Listing) => {
    if (checkingReceipt.current) return;
    if (!authed) {
      window.dispatchEvent(new CustomEvent(ROUTER_OPEN_LOGIN_EVENT));
      return;
    }
    work.setError("");
    setBuying(listing);
  };

  const checkReservations = async () => {
    if (checkingReceipt.current || work.busy) return;
    checkingReceipt.current = true;
    setReceiptCheck("checking");
    work.setError("");
    try {
      const receipt = await checkVoucherReservations(work.actor);
      if (receipt) {
        work.refresh();
        onOrdered(receipt.id);
      } else {
        setReceiptCheck("missing");
      }
    } catch (error) {
      work.setError(voucherErrorText(error));
    } finally {
      checkingReceipt.current = false;
      setReceiptCheck((state) => state === "checking" ? "idle" : state);
    }
  };

  return (
    <section
      aria-label={t("Voucher shop", "卡密选购")}
      className="grid min-w-0 gap-3"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <div
          role="tablist"
          aria-label={t("Card value", "面额")}
          className="-m-1 flex min-w-0 flex-1 items-center gap-1 overflow-x-auto p-1"
        >
          {mine ? (
            <button
              type="button"
              role="tab"
              aria-selected={showMine}
              title={t(
                "Your orders, your cards and redeeming a code",
                "你的买入订单、持有的卡密和卡密兑换",
              )}
              className={chip(showMine)}
              onClick={() => mine.onChange(true)}
            >
              {t("Mine", "我的")}
              {mine.count ? (
                <span
                  className={cn(
                    "tabular-nums",
                    showMine ? "text-sky-600" : "text-amber-600",
                  )}
                >
                  {mine.count}
                </span>
              ) : null}
            </button>
          ) : null}
          {faces.map((value) => (
            <button
              key={value}
              type="button"
              role="tab"
              aria-selected={!showMine && face === value}
              className={chip(!showMine && face === value)}
              onClick={() => {
                setFace(value);
                if (showMine) mine?.onChange(false);
              }}
            >
              {value ? faceLabel(value) : t("All", "全部")}
            </button>
          ))}
        </div>
        <MyAlerts market="voucher" alerts={alerts} />
        <MarketRefreshButton busy={work.busy} onRefresh={work.refresh} label={t("Refresh", "刷新")} />
      </div>

      <BalanceErrandRow state={errandState} extra={shortStock ? reminder : null} />

      {authed && !buying && hasPendingBuy ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800">
          <span role="status">
            {receiptCheck === "missing"
              ? t("No reservation receipt has arrived yet. Check again shortly.", "还未收到锁卡回执，请稍后再检查。")
              : t("Some reservation results are still unknown.", "有锁卡结果尚未确认。")}
          </span>
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            isDisabled={work.busy || receiptCheck === "checking"}
            onPress={() => void checkReservations()}
          >
            {receiptCheck === "checking"
              ? t("Checking reservations…", "正在检查锁卡结果…")
              : t("Check reservations", "检查锁卡结果")}
          </Button>
        </div>
      ) : null}

      {mine && visitedMine ? (
        <div hidden={!showMine} className="grid min-w-0">
          {mine.view}
        </div>
      ) : null}

      {!showMine && error ? (
        <div
          role="alert"
          className={cn(
            errorLine,
            "flex flex-wrap items-center justify-between gap-2",
          )}
        >
          <MoneyError>{error}</MoneyError>
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            onPress={retry}
          >
            {t("Retry", "重试")}
          </Button>
        </div>
      ) : null}

      {!showMine && market ? <VoucherRateNote market={market} t={t} /> : null}
      {showMine ? null : market && !market.trading ? (
        <div className={emptyState}>
          <p>
            {t(
              "The voucher market is not taking new orders yet.",
              "卡密市场暂未开放新交易。",
            )}
          </p>
          <p className="mt-1 text-xs text-slate-400">
            {t(
              "Open orders, your cards and redeeming are not affected.",
              "进行中的订单、已持有的卡密和兑换不受影响。",
            )}
          </p>
        </div>
      ) : market && !items.length && !loading ? (
        <div className={emptyState}>
          <p>
            {face
              ? t(
                  `No ${faceLabel(face)} cards for sale right now.`,
                  `暂无 ${faceLabel(face)} 面额的在售卡密。`,
                )
              : t("No cards for sale right now.", "暂无在售卡密。")}
          </p>
          {reminder ? <div className="mt-3 flex justify-center">{reminder}</div> : null}
          {onSell ? (
            <p className="mt-1 text-xs text-slate-400">
              {t("Have spare balance? ", "有闲置余额？")}
              <button
                type="button"
                className="font-medium text-accent underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                onClick={onSell}
              >
                {t("Sell cards under Selling", "去「挂售」发行并出售卡密")}
              </button>
            </p>
          ) : null}
        </div>
      ) : null}

      {!showMine && missingMinor && splitCovers ? (
        <p role="status" className="text-sm text-slate-600">
          {t(`No single listing covers ${money(missingMinor)}. You can split it over several orders.`, `没有一个挂售够 ${money(missingMinor)}，可以分几单买。`)}
        </p>
      ) : null}

      {!showMine && market?.next ? (
        <p className="text-xs text-slate-500">{translate("walletVoucher.sortLoaded")}</p>
      ) : null}
      {!showMine && items.length ? (
        <ul className={VOUCHER_CARD_GRID}>
          {items.map((listing) => (
            <VoucherListingCard
              key={listing.id}
              listing={listing}
              authed={authed}
              busy={work.busy || receiptCheck === "checking"}
              coverage={coverageMap.get(listing.id)}
              onBuy={() => buy(listing)}
            />
          ))}
        </ul>
      ) : null}

      {/* "Load more" stays in place while its page loads, so focus is not lost. */}
      {showMine ? null : loading ? (
        <p role="status" className="py-6 text-center text-sm text-slate-500">
          {t("Loading…", "加载中…")}
        </p>
      ) : market?.next ? (
        <LoadMore list={{ next: market.next, loadingMore, load }} />
      ) : null}

      {buying && market ? (
        <VoucherBuyDialog
          listing={buying}
          paymentMinutes={market.paymentMinutes}
          pricing={market.pricing}
          initialQuantity={coverageMap.get(buying.id)?.neededQuantity}
          work={work}
          onClose={() => setBuying(null)}
          onChanged={() => void load("", true)}
          onOrdered={(id) => {
            setBuying(null);
            onOrdered(id);
          }}
        />
      ) : null}
    </section>
  );
}

export function VoucherBuyDialog({
  listing: opened,
  paymentMinutes,
  pricing: openedPricing,
  initialQuantity = 1,
  work,
  onClose,
  onChanged,
  onOrdered,
}: {
  listing: Listing;
  paymentMinutes: number;
  pricing: VoucherPricing;
  initialQuantity?: number;
  work: Actions;
  onClose: () => void;
  /** The listing changed under the buyer; the shop rereads its cards. */
  onChanged: () => void;
  onOrdered: (orderId: string) => void;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  // A failed buy shows here, not again on the page behind.
  useClaimedError(work);
  /** The terms on screen; replaced by the current ones after a refused buy. */
  const [listing, setListing] = React.useState(opened);
  /**
   * What changed since the buyer last looked; null when nothing did. "price"
   * is a rate move alone; "rate" means the rate went stale and CNY is off sale.
   */
  const [changed, setChanged] = React.useState<
    "terms" | "price" | "gone" | "rate" | "unavailable" | null
  >(null);
  /** The pricing behind the price on screen; a recheck brings the current one. */
  const [pricing, setPricing] = React.useState(openedPricing);
  const [checking, setChecking] = React.useState(false);
  const [checkout, setCheckout] = React.useState<VoucherCheckout | null>(null);
  const [limitError, setLimitError] = React.useState("");
  const [pending, setPending] = React.useState<VoucherBuy | null>(
    () => pendingVoucherBuy(work.actor, opened.id),
  );
  const submitting = React.useRef(false);
  const alive = React.useRef(true);
  React.useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const errorText = useVoucherErrorText();
  const readLimit = React.useCallback(async () => {
    setCheckout(null);
    setLimitError("");
    try {
      const next = await voucherRead<VoucherCheckout>("buyLimit", { id: opened.id });
      if (alive.current) setCheckout(next);
    } catch (e) {
      if (alive.current) setLimitError(errorText(e));
    }
  }, [opened.id, errorText]);
  React.useEffect(() => {
    void readLimit();
  }, [readLimit]);
  const limit = buyQuantityLimit(listing.faceMinor, checkout?.stock ?? listing.stock, checkout);
  const max = limit.max;
  const [deposit, setDeposit] = React.useState(true);
  const [quantity, setN] = React.useState(() => Math.max(1, Math.floor(initialQuantity)));
  React.useEffect(() => {
    if (checkout) setN((value) => Math.min(value, Math.max(1, max)));
  }, [checkout, max]);
  const n = Math.min(quantity, Math.max(1, max));
  const gone =
    changed === "gone" || changed === "rate" || changed === "unavailable";
  const price = listing.priceMinor;
  const valid = !gone && !checking && price !== null && n >= 1 && n <= max;
  const faceTotal = valid ? money(listing.faceMinor * n) : "—";
  const limitId = React.useId();
  const orders = voucherCheckoutOrders(checkout, listing.id, max, t, work.refusedOrder);
  const limitText = buyLimitText(limit.reason, max, checkout, orders.reason, t);
  const rate = listing.currency === "CNY" ? pricing.usdCnyRateMicros : null;
  const close = () => {
    if (!work.busy) onClose();
  };
  /** A refused buy may mean the stock or price moved: show the current terms. */
  const recheck = async () => {
    setChecking(true);
    try {
      const { now, pricing: current } = await currentListing(listing);
      setPricing(current);
      if (typeof now !== "object" || !now) {
        // Off sale: the notice below explains it in place of the refusal.
        work.setError("");
        onChanged();
        setChanged(now ?? "gone");
        return;
      }
      const terms =
        now.version !== listing.version ||
        now.priceMinor !== listing.priceMinor;
      if (now.stock !== listing.stock || terms) onChanged();
      setListing(now);
      // Stock alone, or nothing, moved: the refusal had another reason
      // (its coded error stays).
      if (!terms) return;
      work.setError("");
      setChanged(
        now.version === listing.version && now.stock === listing.stock
          ? "price"
          : "terms",
      );
    } catch {
      // Could not reread: the error from the buy stays as it is.
    } finally {
      setChecking(false);
    }
  };
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (submitting.current || work.busy || (!pending && !valid)) return;
    submitting.current = true;
    setChanged(null);
    try {
      const command = voucherBuyCommand(pending, listing, n, deposit);
      if (!command) return;
      const receipt = await work.run(command, (r) => onOrdered(r.id));
      if (receipt || !alive.current) return;
      const unresolved = pendingVoucherBuy(work.actor, command.listingId);
      setPending(unresolved);
      // Only a conclusive refusal releases the original terms for repricing.
      if (!unresolved) await Promise.all([recheck(), readLimit()]);
    } finally {
      submitting.current = false;
    }
  };
  return (
    <Modal.Backdrop
      isOpen
      onOpenChange={(open) => (open ? undefined : close())}
    >
      <Modal.Container placement="center" className="p-0 sm:p-4">
        <Modal.Dialog className="light flex max-h-dvh w-full max-w-none flex-col overflow-hidden rounded-none bg-card text-card-foreground sm:max-h-[calc(100dvh-2rem)] sm:max-w-md sm:rounded-xl">
          <form
            className="flex min-h-0 flex-1 flex-col"
            onSubmit={(e) => void submit(e)}
          >
            <Modal.CloseTrigger isDisabled={work.busy} />
            <Modal.Header>
              <Modal.Heading>
                {t(
                  `Buy ${faceLabel(listing.faceMinor)} cards`,
                  `购买 ${faceLabel(listing.faceMinor)} 卡密`,
                )}
              </Modal.Heading>
            </Modal.Header>
            <Modal.Body className="grid min-h-0 content-start gap-4 overflow-y-auto">
              {pending ? (
                <p role="status" className="text-sm text-slate-700">
                  {t(
                    "The reservation result is still unknown. Check the original request before starting another.",
                    "锁卡结果尚未确认。请先检查原请求的结果，再提交新的锁卡。",
                  )}
                </p>
              ) : (
                <>
                  <div className="grid gap-1.5">
                    <span className="text-sm font-medium text-slate-700">
                      {t("Number of cards", "购买张数")}
                    </span>
                    <QuantityStepper
                      value={n}
                      max={max}
                      total={checkout?.stock ?? listing.stock}
                      onChange={setN}
                      label={t("Number of cards", "购买张数")}
                      disabled={work.busy || gone || !checkout || checking}
                    />
                    {!checkout && !gone ? limitError ? (
                      <div className="flex flex-wrap items-center gap-2">
                        <span role="alert" className={errorLine}>
                          {t("Could not read the purchase limit. ", "暂无法读取本单可购额度。")}<MoneyError>{limitError}</MoneyError>
                        </span>
                        <Button size="sm" variant="outline" className={actionButton} onPress={() => void readLimit()}>
                          {t("Retry", "重试")}
                        </Button>
                      </div>
                    ) : (
                      <span role="status" className="text-xs text-slate-500">
                        {t("Checking your purchase limit…", "正在核对本单可购额度…")}
                      </span>
                    ) : null}
                    {limitText && !gone ? (
                      <span
                        id={limitId}
                        role={max < 1 ? "alert" : undefined}
                        className={cn(
                          "text-xs",
                          max < 1 ? "font-medium text-amber-700" : "text-slate-500",
                        )}
                      >
                        {limitText}
                      </span>
                    ) : null}
                  </div>
                  <dl className="grid gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm">
                    <div className="flex items-baseline justify-between gap-3">
                      <dt className="text-slate-600">
                        {t("Balance you get", "到账余额")}
                      </dt>
                      <dd className="font-semibold tabular-nums text-slate-900">
                        {faceTotal}
                      </dd>
                    </div>
                    <div className="flex items-baseline justify-between gap-3">
                      <dt className="text-slate-600">
                        {t("You pay the seller", "向卖家支付")}
                      </dt>
                      <dd className="font-semibold tabular-nums text-slate-900">
                        {valid && price !== null ? money(price * n, listing.currency) : "—"}
                      </dd>
                    </div>
                    {valid ? (
                      <div className="flex items-baseline justify-between gap-3 text-xs">
                        <dt className="shrink-0 text-slate-500">
                          {t("Priced at", "计价")}
                        </dt>
                        <dd className="min-w-0 break-words text-right tabular-nums text-slate-600">
                          {voucherPriceLine(listing.effectiveBps, rate, t)}
                        </dd>
                      </div>
                    ) : null}
                    <div className="flex items-baseline justify-between gap-3 text-xs">
                      <dt className="shrink-0 text-slate-500">
                        {t("Pay by", "付款方式")}
                      </dt>
                      <dd className="min-w-0 break-words text-right text-slate-600">
                        {listing.method}
                      </dd>
                    </div>
                  </dl>
                  <label className="flex min-w-0 cursor-pointer items-start gap-2 p-1 text-sm text-slate-700">
                    <input
                      type="checkbox"
                      className="mt-0.5 size-4 shrink-0 border-input focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring"
                      checked={deposit}
                      disabled={work.busy}
                      onChange={(e) => setDeposit(e.target.checked)}
                    />
                    <span className="grid min-w-0 gap-1">
                      <span className="font-medium">{translate("walletVoucher.deposit.label")}</span>
                      <span className="text-xs leading-5 text-slate-600">{translate("walletVoucher.deposit.hint")}</span>
                    </span>
                  </label>
                  <section className="grid min-w-0 gap-1 rounded-lg border border-slate-300 p-3 text-sm">
                    <h3 className="flex flex-wrap items-baseline gap-x-2 font-medium text-slate-900">
                      {t("Seller", "卖家")}
                      {listing.sellerTag ? <span className="font-mono text-xs text-slate-600">#{listing.sellerTag}</span> : null}
                    </h3>
                    {listing.sellerRecord ? (
                      <p className="text-sm leading-5 tabular-nums text-slate-700">
                        {voucherSellerText(listing.sellerRecord, translate).checkout}
                      </p>
                    ) : null}
                  </section>
                  <ol className="grid list-decimal gap-1 pl-5 text-xs leading-5 text-slate-500">
                    <li>
                      {t(
                        "Reserving locks this price and shows the seller’s payment details on the order.",
                        "锁卡即锁定当前售价，订单里会显示卖家的收款资料。",
                      )}
                    </li>
                    <li>
                      {t(
                        `Pay within ${paymentMinutes} minutes, then mark the order as paid.`,
                        `请在 ${paymentMinutes} 分钟内付款，并在订单中点击「我已付款」。`,
                      )}
                    </li>
                    <li>
                      {deposit ? translate("walletVoucher.deposit.step", { amount: faceTotal }) : t(
                        "Once the seller confirms the payment, the cards are yours to redeem.",
                        "卖家确认收款后交卡，兑换后余额立即到账。",
                      )}
                    </li>
                  </ol>
                  {orders.links.map((order) => (
                    <Button
                      key={order.id}
                      size="sm"
                      variant="outline"
                      className={cn(actionButton, "justify-self-start")}
                      onPress={() => onOrdered(order.id)}
                    >
                      {`${order.label} ${order.id.slice(-8)}`}
                    </Button>
                  ))}
                  {changed ? (
                    <p
                      role="alert"
                      className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800"
                    >
                      {changed === "rate"
                        ? t(
                            "The exchange rate could not be updated, so CNY listings are paused. Nothing was reserved; try again later.",
                            "人民币汇率暂时无法更新，人民币挂售暂停出售，未锁定任何卡密，请稍后再试。",
                          )
                        : changed === "price"
                          ? t(
                              "The exchange rate just updated. The price above is current; check it and reserve again.",
                              "汇率刚刚更新，上方已是最新售价，请核对后重新锁卡。",
                            )
                          : changed === "unavailable"
                            ? t(
                                "This listing is not open to buyers right now. Nothing was reserved; try again later.",
                                "该挂售暂不可购，未锁定任何卡密，请稍后再试。",
                              )
                            : gone
                              ? t(
                                  "This listing has just sold out or been taken down. Nothing was reserved.",
                                  "该挂售刚刚售罄或已下架，未锁定任何卡密。",
                                )
                              : t(
                                  "Another buyer or the seller just changed this listing. The stock and price above are current; check them and reserve again.",
                                  "该挂售刚被其他买家或卖家更新，上方已是最新库存和售价，请核对后重新锁卡。",
                                )}
                    </p>
                  ) : null}
                </>
              )}
              {work.error ? (
                <p role="alert" className={cn(errorLine, "break-words")}>
                  <MoneyError>{work.error}</MoneyError>
                </p>
              ) : null}
            </Modal.Body>
            <Modal.Footer className="flex-wrap justify-end gap-2">
              <Button
                variant="ghost"
                className="min-h-11"
                isDisabled={work.busy}
                onPress={close}
              >
                {gone ? t("Close", "关闭") : t("Cancel", "取消")}
              </Button>
              {gone && !pending ? null : (
                <Button
                  type="submit"
                  variant="primary"
                  className="min-h-11"
                  isDisabled={(!pending && !valid) || work.busy}
                  aria-describedby={!pending && max < 1 && limitText ? limitId : undefined}
                >
                  {pending
                    ? work.busy
                      ? t("Checking the reservation…", "正在检查锁卡结果…")
                      : t("Check the reservation", "检查锁卡结果")
                    : work.busy
                      ? t("Reserving…", "正在锁卡…")
                    : checking
                      ? t("Checking the listing…", "正在核对挂售…")
                      : t("Reserve cards", "确认锁卡")}
                </Button>
              )}
            </Modal.Footer>
          </form>
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}

/** Why the order cannot take more cards; "" when the listing's stock is all
 * that limits it (the stepper shows that). */
function buyLimitText(
  reason: ReturnType<typeof buyQuantityLimit>["reason"],
  max: number,
  checkout: VoucherCheckout | null,
  blocked: string,
  t: (en: string, zh: string) => string,
) {
  switch (reason) {
    case "batch":
      return t(`${voucherMaxBatch} per order`, `每单最多 ${voucherMaxBatch} 张`);
    case "perOrder":
      return checkout
        ? t(
            `Your account’s limit is ${money(checkout.maxMinor)} per order, so up to ${max} of these.`,
            `账户单笔上限 ${money(checkout.maxMinor)}，本单最多 ${max} 张。`,
          )
        : "";
    case "openOrders":
      if (!checkout) return "";
      return max < 1
        ? checkout.maxMinor > 0
          ? t(
              `Your open orders leave ${money(checkout.maxMinor)} of your purchase limit, less than one of these cards.`,
              `未完成的订单已占用大部分购入额度，仅剩 ${money(checkout.maxMinor)}，不足一张。`,
            )
          : blocked
        : t(
            `Your open orders use part of your purchase limit, leaving room for ${max} of these cards.`,
            `未完成的订单已占用部分购入额度，本单最多 ${max} 张。`,
          );
    case "sellerExposure":
      return max < 1
        ? t("This seller has no reservation capacity for new buyers right now.", "该卖家暂时用满了新买家预留额度。")
        : t(`This seller can reserve up to ${max} card(s) for you right now.`, `该卖家现在最多可为你预留 ${max} 张。`);
    case "noResolver":
      return t("No independent handler can resolve a dispute for this listing.", "该挂售暂缺可裁决争议的独立处理人。");
    case "sellerOutflow":
      return t(`The seller's current wallet outflow limit allows up to ${max} card(s).`, `受卖家当前钱包转出额度限制，本单最多 ${max} 张。`);
    case "buyerIncoming":
      return t(`Your current wallet incoming limit allows up to ${max} card(s).`, `受你当前钱包转入额度限制，本单最多 ${max} 张。`);
    case "orderSlots":
      return t("There are too many unfinished purchases for this transaction.", "相关未完成订单过多，暂无法锁卡。");
    case "attempts":
      return t("Too many purchase attempts. Try again later.", "锁卡操作过于频繁，请稍后重试。");
    case "accountHold":
      return t("We’re checking your account. You can’t buy vouchers right now.", "你的账户正在核对账目，暂时不能买卡。");
    case "unavailable":
      return t("This listing is temporarily unavailable.", "该挂售暂不可购。");
    case "restricted": {
      const restriction = checkout?.restriction;
      if (restriction?.reason === "unpaid") {
        const at = new Date(restriction.until).toLocaleString();
        return t(
          `${restriction.limit} orders were cancelled or left unpaid within 24 hours. You can buy again after ${at}.`,
          `24 小时内已有 ${restriction.limit} 笔订单取消或超时未付款，${at} 后可再下单。`,
        );
      }
      return t(
        "You can’t place new orders after a confirmed false or reversed payment.",
        "已核实有虚假付款或付款撤回，当前账户不能下新单。",
      );
    }
    default:
      return "";
  }
}
