"use client";
import { BuyerTable, DepartedBuyers, DepartureSummary } from "./buyers";
import { LimitLine } from "./limits";
import { MaintenancePanel } from "@/components/market/maintenance";
import { SellerClaims, type ClaimFeed } from "../claims";
import { AccountNotice } from "../account-notice";
import { loaded, useMissing } from "../personal-link";

import * as React from "react";
import { BuyersWaiting } from "@/components/market/alerts/demand";
import { useSellerStart } from "@/components/market/seller-start";
import { SellBalanceLink } from "@/components/market/seller-steps";
import { Alert, Button } from "@heroui/react";
import { ChevronDown, Coins, Gauge, Loader2, Plus, Search, Users, Wallet, X } from "lucide-react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { lazyModule } from "@/components/common/lazy-module";
import { RentalStat } from "@/components/dashboard/share-market/rental-ui";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { ShareFreeUsers } from "@/components/dashboard/share-free-users";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { closeShareMarketListing } from "@/lib/api";
import { PROVIDER_ACCESS_HREF, shareMarketHref } from "@/lib/dashboard-nav";
import type { ShareMarketListing } from "@/lib/types";
import { providerCategoryKeyLabel } from "@/lib/provider-presentation";
import { modelName } from "@/components/market/token/model-groups";
import { discountText as inputText, editDiscount, type DiscountDraft } from "@/components/market/token/pricing";
import { Dialog, Empty, field, heading, useData, type Supply } from "@/components/market/token/common";
import { getCommissionPolicy } from "@/lib/wallet-policy-api";
import { cn } from "@/lib/utils";
import { SellerNamed, SellerSource, type SourceReviews } from "./custom-source";
import { Block, card, choice, chosen, daily, DailyBuyer, Discount, discountText, label, Notice, other, Stepper, sub, Tag, useClock, useDaily, useNow, useTask, useWords, Who } from "./common";
import { changeText, closeListingDescription, endingHint, endingNotice, leftoverNotice, listingAdvice, listingRetention, orderFailureNotice, orderWaitingNotice, renewalLossText, sellingOutage, shareReason } from "./messages";
import { filterSelling, hasRefunds, listingExpanded, listingSales, linkedDeparture, oldSeatRows, relistHint, sellingOverview, sellingRows, sellingTarget, type SellingSummary } from "./selling-model";
import { offerShare } from "./share";
import { ShareButton } from "./share-button";
import { SellerPreview } from "./seller-record";
import { SpeedLine } from "./speed";
import { buyerUsage, choices, closedWithBuyers, cost, currentQuota, DAY, dayFee, family, familyKeyName, HOUR, listedOffers, money, newBuyerQuota, nextQuota, offerStatus, paidBuyers, parallel, percent, planName, refusal, renewalLoss, searchHint, sellerLoad, usageText, used, type Candidate, type Capacity, type Item, type ListingEdit, type Offer, type Policy, type SellerProfile, type SellerRecord, type SellerSubscription, type Terms, WHOLE } from "./model";
import { idleFirst, idleText, listingSummary, moreIdle, sharedTerms, spareText, startTerms, type SharedTerms, type SpareSum } from "./spare";
import { Estimate, PriceField, priceOf, selfUse, usePrice, violationText } from "./whole";
import type { ListManyProps } from "./list-many";

const [ListMany] = lazyModule<ListManyProps>(async () => (await import("./list-many")).ListMany);

/** "0.3 折" is 30 thousandths of the official price. Follows `initial` until it is changed. */
export function useRate(initial: number) {
  const unit = useLocaleText().locale === "zh-CN" ? "折" : "%";
  const [changed, setDraft] = React.useState<DiscountDraft>();
  const draft = changed ?? { ppm: initial * 1000 };
  return {
    text: inputText(draft, unit),
    setText: (text: string) => setDraft(editDiscount(text, unit, true)),
    rate: draft.ppm ? draft.ppm / 1000 : null,
  };
}

type Parts = Omit<Terms, "rateMilli" | "whole">;
const ENTIRE = { totalDailyUsd: WHOLE, minDailyUsd: WHOLE, trialEnabled: false, whole: true };

export function TermsFields<T extends SharedTerms & { totalDailyUsd?: number }>({
  prefix,
  terms,
  change,
  rate,
  policy,
  peers,
  editing,
  reference,
  children,
}: {
  prefix: string;
  terms: T;
  change: (terms: T) => void;
  rate: ReturnType<typeof useRate>;
  policy: Policy;
  peers: number[] | null;
  editing?: Offer;
  /** What the account can serve, under the amounts. */
  reference?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const { totalDailyUsd: total, minDailyUsd: min } = terms;
  const preview = editing && editing.soldDailyUsd > 0 && total !== undefined
    ? newBuyerQuota({ ...editing, minDailyUsd: min, availableDailyUsd: total - editing.soldDailyUsd }, policy)
    : undefined;
  return (
    <>
      <div className="flex flex-wrap gap-x-6 gap-y-4">
        {total !== undefined && (
          <div className="grid gap-2">
            <span className={label}>{w("每天一共卖多少", "Sell per day in total")}</span>
            <Stepper size="sm" id={prefix + "-total"} name={w("每日总额度，美元", "Daily total in dollars")} value={total} min={min} onChange={(value) => change({ ...terms, totalDailyUsd: value })} />
          </div>
        )}
        <div className="grid gap-2">
          <span className={label}>{w("每人最少买多少", "Smallest purchase")}</span>
          <Stepper size="sm" id={prefix + "-min"} name={w("最低购买额度，美元", "Smallest purchase in dollars")} value={min} min={policy.minDailyUsd} max={total} onChange={(value) => change({ ...terms, minDailyUsd: value })} />
        </div>
      </div>
      {preview?.leftoverReason === "sold_out" && (
        <p role="status" className="text-xs leading-5 text-amber-800 tabular-nums">
          {w(`这样会剩 $${preview.availableDailyUsd}/天，不到最低，新买家买不了。`,
            `This would leave $${preview.availableDailyUsd} a day, below the minimum for new buyers.`)}
        </p>
      )}
      {reference}
      <div className="grid gap-2">
        <label htmlFor={prefix + "-rate"} className={label}>{w("按官方价几折卖", "Share of the official price")}</label>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="inline-flex items-center gap-2 text-sm text-slate-700">
            <input
              id={prefix + "-rate"}
              className={cn(field, "w-24 text-base tabular-nums")}
              inputMode="decimal"
              autoComplete="off"
              aria-invalid={rate.rate === null}
              aria-describedby={prefix + "-rate-hint"}
              value={rate.text}
              onChange={(event) => rate.setText(event.target.value)}
            />
            {w("折", "%")}
          </span>
          <span id={prefix + "-rate-hint"} className={cn(sub, "tabular-nums", rate.rate === null && "text-rose-700")}>
            {rate.rate === null
              ? w("填 0.01 到 10 之间", "Between 0.1 and 100")
              : w(`$1 额度收 ${money(dayFee(1, rate.rate))}，$30/天 是 ${money(cost(30, rate.rate))}/30 天`, `$1 of quota costs ${money(dayFee(1, rate.rate))}; $30 a day is ${money(cost(30, rate.rate))} for 30 days`)}
          </span>
        </div>
        {children}
        {rate.rate !== null && peers ? <Peers rate={rate.rate} peers={peers} /> : null}
      </div>
      {terms.allowSevenDays !== undefined && (
        <label className="flex h-9 w-fit cursor-pointer items-center gap-2.5 text-sm text-slate-800">
          <input type="checkbox" className="size-4 accent-sky-700" checked={terms.allowSevenDays} onChange={(event) => change({ ...terms, allowSevenDays: event.target.checked })} />
          {t("shareMarket.term.allow")}
        </label>
      )}
      <label className="flex min-h-9 w-fit cursor-pointer items-center gap-2.5 text-sm text-slate-800">
        <input type="checkbox" className="size-4 accent-sky-700" checked={terms.trialEnabled} onChange={(event) => change({ ...terms, trialEnabled: event.target.checked })} />
        {w(`允许每人免费试用一次（$${policy.trialUsdMicros / 1_000_000}，${policy.trialHours} 小时）`, `One free trial per buyer ($${policy.trialUsdMicros / 1_000_000}, ${policy.trialHours} hours)`)}
      </label>
    </>
  );
}

function SpareLine(figures: Parameters<typeof spareText>[0]) {
  const { text, warning } = spareText(figures, useWords());
  return (
    <div className="grid gap-1 tabular-nums [overflow-wrap:anywhere]">
      {text ? <p className={sub}>{text}</p> : null}
      {warning ? <p role="status" className="text-xs leading-5 text-amber-800">{warning}</p> : null}
    </div>
  );
}

function CapacityLine({ capacity }: { capacity: Capacity | null }) {
  const w = useWords();
  if (!capacity) return null;
  return (
    <p className={cn(sub, "tabular-nums")}>
      {w("参考：这个账号每天大约有 ", "For reference: this account can serve about ")}
      <b className="font-semibold text-slate-900">${capacity.dailyUsd.toLocaleString("en-US")}</b>
      {w(
        ` 额度。按本期 ${capacity.windowDays} 天已用 ${percent(capacity.usedMilli)}、经过你 Client 的用量推算；别处也在用这个账号的话，实际会更多。`,
        ` a day, judging by what your Client used of the current ${capacity.windowDays} days (${percent(capacity.usedMilli)}). If the account is also used elsewhere, it has more.`,
      )}
    </p>
  );
}

export function SearchField({ support, whole, checked, change, hint }: {
  support: Candidate["webSearch"]; whole: boolean; checked: boolean; change: (value: boolean) => void;
  hint?: string;
}) {
  const w = useWords();
  return (
    <label className="flex w-fit items-start gap-2.5 text-sm text-slate-800">
      <input type="checkbox" className="mt-0.5 size-4 shrink-0 accent-sky-700" checked={checked}
        disabled={!support?.pricePicos && !checked} onChange={event => change(event.target.checked)} />
      <span className="grid gap-1">
        {w("允许买家联网搜索", "Allow buyers to search the web")}
        <span className={sub}>{hint ?? searchHint(support, whole, w)}</span>
      </span>
    </label>
  );
}

/** Where this price stands among the same kind of subscription. */
export function peerRates(shop: Item[], share: Candidate | Offer) {
  return shop.filter((item) => !item.whole && !item.own && item.steady && item.burnMilli == null && family(item) === family(share)
    && !refusal(item, item.availableDailyUsd)).map((item) => item.rateMilli);
}

function Peers({ rate, peers }: { rate: number; peers: number[] }) {
  const w = useWords();
  if (!peers.length) return <p className={sub}>{w("目前没有可比较的稳定挂售。", "No stable listings to compare right now.")}</p>;
  const all = [...peers, rate];
  const low = Math.max(0, Math.min(...all) - 6);
  const high = Math.max(...all) + 6;
  const x = (value: number) => 12 + ((value - low) / (high - low)) * 436;
  const rank = peers.filter((peer) => peer < rate).length + 1;
  return (
    <div>
      <svg viewBox="0 0 460 26" role="img" aria-label={w(`同类折扣，你从低到高排第 ${rank}`, `Prices of the same kind; yours is number ${rank}`)} className="block h-auto w-full max-w-lg">
        <line x1="12" x2="448" y1="13" y2="13" stroke="#94a3b8" />
        {peers.map((peer, index) => <circle key={index} cx={x(peer)} cy="13" r="5" fill="#94a3b8" />)}
        <circle cx={x(rate)} cy="13" r="8" className="fill-accent" stroke="#fff" strokeWidth="2" />
      </svg>
      <p aria-hidden className={cn(sub, "flex max-w-lg justify-between")}><span>{w("便宜 ", "Lower ")}{discountText(Math.max(1, low), w)}</span><span>{w("贵 ", "Higher ")}{discountText(high, w)}</span></p>
      <p className={cn(sub, "tabular-nums")}>{w(`与 ${peers.length} 个能买的稳定同类相比，你的价格从低到高排第 ${rank}。`, `Your price ranks ${rank} of ${all.length} including similar stable listings available now.`)}</p>
    </div>
  );
}

/** For a Share that answers everything with one model. */
function SellerFixedModel({ model }: { model: string | null }) {
  const w = useWords();
  if (!model) return null;
  return (
    <p className={cn(sub, "[overflow-wrap:anywhere]")}>
      {w(
        `这个 Share 固定由 ${modelName(model)} 回答：买家工具的小任务也按它的价格扣额度。想让买家自己选模型，在 Client 的供应商设置里把「模型策略」改成「模型透传」。`,
        `This Share is always answered by ${modelName(model)}: even small background requests use the buyer's quota at its price. To let buyers choose the model, set “Model policy” to “Pass through” in the provider settings on the Client.`,
      )}
    </p>
  );
}

type Seats = { listings?: ShareMarketListing[]; loading: boolean; error?: string; refresh: () => void };

export function Selling({ authed, shop, focus, buyer, changed, startGroup, seats }: { authed: boolean; shop: Item[]; focus?: string; buyer?: string; changed: () => void; startGroup: () => void; seats: Seats }) {
  const w = useWords();
  const { t, locale } = useLocaleText();
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const alertNames = React.useMemo(() => ({
    providerName: (key: string) => familyKeyName(key, providerCategoryKeyLabel(key, locale)),
  }), [locale]);
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const feedback = useDaily<ClaimFeed>(authed ? "me/claims" : null, version, 30_000);
  const shares = useDaily<{ policy: Policy; items: Candidate[] }>(authed ? "me/candidates" : null, version, 60_000);
  const offers = useDaily<{ items: Offer[]; summary?: SellingSummary; sellerRecord: SellerRecord; sellerProfile?: SellerProfile; approvalRequired: boolean }>(authed ? "me/offers" : null, version, 20_000);
  const approval = offers.data?.approvalRequired ? t("marketAccess.approvalRequired") : "";
  // The check of a self-entered address is asked for in the Token Market.
  const custom = [...(shares.data?.items ?? []), ...(offers.data?.items ?? [])].some((item) => item.source?.custom);
  const supply = useData<{ items: Supply[] }>(authed && custom ? "me/supply" : null, version, 60_000);
  const reviews: SourceReviews = { rows: supply.data?.items, settled: !!supply.data || !!supply.error, reload: bump };
  const refresh = () => {
    bump();
    changed();
  };
  const all = offers.data?.items ?? [];
  const departed = linkedDeparture(all, focus, buyer);
  const mine = sellingRows(listedOffers(all, departed), useNow(), w, shares.data?.policy);
  const legacy = oldSeatRows(seats.listings ?? []);
  const loadingSeats = seats.loading && !seats.listings;
  const { guide, hasSales } = useSellerStart("share", {
    enabled: !authed || !!(shares.data && offers.data && !loadingSeats),
    hasShares: !!shares.data?.items.length,
    hasListings: !!offers.data?.items?.length || legacy.length > 0,
    refreshShares: bump,
  });
  const visible = mine.map(row => row.offer);
  const hasOpen = visible.some(offer => offer.status !== "closed");
  const [query, search] = React.useState("");
  const [onlyAttention, filter] = React.useState(false);
  const { matching, searchable, attentionCount } = filterSelling(mine, query, onlyAttention, w);
  const open = matching.filter(({ offer }) => offer.status !== "closed");
  const closed = matching.filter(({ offer }) => offer.status === "closed");
  const free = (shares.data?.items ?? []).filter((share) => !share.offerId);
  const idle = useDaily<SpareSum>(authed && hasOpen && free.length ? "me/spare" : null, version, 60_000);
  const more = moreIdle(idle.data, w);
  const error = shares.error || offers.error || seats.error;
  // The form is the page until something is on sale, one button afterwards.
  const [adding, add] = React.useState<boolean | { shareId: string; before?: Candidate[] }>();
  // Polls can remove every candidate while a batch still has results to show.
  const [batch, setBatch] = React.useState<Candidate[]>();
  const switching = typeof adding === "object" ? adding : undefined;
  const switchToDaily = (shareId: string) => {
    setBatch(undefined);
    add({ shareId, before: shares.data?.items });
    seats.refresh();
    refresh();
  };
  const target = sellingTarget(visible, focus, buyer);
  const gone = !!(offers.data && buyer && !target);
  const missingListing = useMissing(JSON.stringify([focus, buyer]), loaded(offers, shares) ? gone : undefined);
  const overview = sellingOverview(visible, offers.data?.summary, shares.data?.policy);
  const [expanded, expand] = React.useState<Record<string, boolean>>({});
  React.useEffect(() => {
    setBatch(undefined);
    expand({});
    search("");
    filter(false);
  }, [focus, buyer]);
  const clock = useClock();
  const searchLabel = w("搜子域名或标题", "Subdomain or title");
  const firstGroup = hasOpen ? "on" : "off";
  const onlySeats = legacy.length > 0 && free.every((share) => share.blockedReason === "seat_listing");
  const showCreate = gone || departed ? !!adding
    : (adding ?? (!!focus && !target)) || (!hasOpen && !onlySeats && !loadingSeats);
  // Wait for a fresh candidate, including its blocked reason, before selecting it.
  const waiting = switching && switching.before === shares.data?.items;
  const form = !!shares.data && !!offers.data && (!!batch || (!!free.length && (switching
    ? !waiting && free.some((share) => share.shareId === switching.shareId)
    : showCreate)));
  React.useEffect(() => {
    if (!switching || !form) return;
    const frame = requestAnimationFrame(() => document.getElementById("daily-create")?.focus());
    return () => cancelAnimationFrame(frame);
  }, [switching, form]);
  return (
    <div className={cn("grid min-w-0", visible.length ? "gap-3" : "gap-5")}>
      {missingListing && (
        <AccountNotice missing={w(
          "当前账号里没找到这个挂售，可能已下架，也可能属于你的另一个账号。",
          "This listing isn't in the current account. It may be taken down or belong to another account of yours.",
        )}>
          {!hasOpen && !!free.length && !form && (
            <Button size="sm" variant="outline" className="h-9 focus-visible:outline-offset-[-2px]" onPress={() => add(true)}><Plus aria-hidden className="size-4" />{w("挂售 Share", "Sell a Share")}</Button>
          )}
        </AccountNotice>
      )}
      {offers.data?.sellerRecord && <SellerPreview record={offers.data.sellerRecord} profile={offers.data.sellerProfile} />}
      {feedback.error && <Alert status="danger">{feedback.error}</Alert>}
      <SellerClaims market="share" items={feedback.data?.items} refresh={refresh} />
      {overview && (
        <dl className="grid min-w-0 grid-cols-2 gap-2 [overflow-wrap:anywhere] lg:grid-cols-4">
          <RentalStat icon={Gauge} label={w("每天已卖出", "Sold per day")} value={`$${overview.sold.toLocaleString("en-US")}`}>
            <span className="block text-[11px] leading-4 text-slate-600">
              {w(`还能卖 $${overview.available}`, `$${overview.available} left`)}
              {overview.whole > 0 && w(`，另有 ${overview.whole} 份整租`, ` · ${overview.whole} whole ${overview.whole === 1 ? "Share" : "Shares"}`)}
            </span>
          </RentalStat>
          <RentalStat icon={Coins} label={w("本月净收入", "Net this month")} value={money(overview.monthNetUnits)}
            hint={w("UTC 1 日起", "Since the 1st UTC")} />
          <RentalStat icon={Wallet} label={w("待进钱包", "On its way")} value={money(overview.pendingUnits)}
            hint={w("结算 7 天后进钱包", "7 days after settlement")}>
            <SellBalanceLink />
          </RentalStat>
          <RentalStat icon={Users} label={w("买家", "Buyers")} value={String(overview.buyers)}>
            {BigInt(overview.refunded30dUnits) > 0n && (
              <span className="block text-[11px] leading-4 text-slate-600">
                {w(`近 30 天退给买家 ${money(overview.refunded30dUnits)}`, `${money(overview.refunded30dUnits)} refunded in the last 30 days`)}
              </span>
            )}
          </RentalStat>
        </dl>
      )}
      <DepartureSummary offers={all} w={w} />
      {visible.length > 0 && hasRefunds(visible, overview) && (
        <p className={cn(sub, overview && "-mt-1")}>{t("market.platformCoverHelp")}</p>
      )}
      {authed && <MaintenancePanel />}
      {guide}
      <BuyersWaiting market="share" version={version} names={alertNames} />
      {error ? <Alert status="danger">{error}</Alert> : null}
      {(!shares.data && shares.loading) || (waiting && !shares.error) ? (
        <p role="status" className="py-10 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p>
      ) : switching && offers.data && !form && !error ? (
        <Alert status="warning">
          {shareReason("share_changed", w)}{" "}
          <Button size="sm" variant="outline" className="h-9" onPress={() => add(false)}>{w("返回", "Back")}</Button>
        </Alert>
      ) : !batch && hasSales && !legacy.length && shares.data && !shares.data.items.length ? (
        <Empty>
          <p>{w("你还没有 Share。先在自己的 Client 上建一个，它会出现在这里。", "You have no Shares yet. Create one on your Client and it appears here.")}</p>
        </Empty>
      ) : shares.data && form ? (
        <Create key={switching ? `seats:${switching.shareId}` : focus ?? ""} reviews={reviews} approval={approval} shares={batch ?? free}
          offers={offers.data?.items ?? []} policy={shares.data.policy} shop={shop} focus={switching?.shareId ?? focus}
          many={!!batch} toggleMany={() => { add(true); setBatch(batch ? undefined : free); }} refresh={refresh}
          hasSeats={legacy.length > 0} cancel={hasOpen ? () => add(false) : undefined} done={() => {
            if (batch) { setBatch(undefined); search(""); filter(false); }
            add(false);
            refresh();
          }} />
      ) : null}
      {approval && visible.length > 0 && (
        <p className={sub}>
          {approval}{locale === "zh-CN" ? "" : " "}
          <a href={PROVIDER_ACCESS_HREF} className="rounded font-medium text-accent hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
            {t("providerCenter.tab.access")}
          </a>
        </p>
      )}
      {[
        ["on", w("挂售中", "On sale"), open] as const,
        ["off", closed.some(({ offer }) => !(offer.subscriptionIds?.length ?? offer.buyers)) ? w("已下架", "Closed") : closedWithBuyers(w), closed] as const,
      ].map(([key, title, list]) =>
        list.length || (key === firstGroup && visible.length) ? (
          <section key={key} className={cn("grid min-w-0 gap-2", key === "off" && "border-t border-slate-200 pt-5")} aria-labelledby={"daily-" + key}>
            <div className="flex min-h-9 min-w-0 flex-wrap items-center gap-2">
              <h3 id={"daily-" + key} className={heading}>
                {title}{list.length > 0 && <span className="ml-1.5 tabular-nums text-slate-400">{list.length}</span>}
              </h3>
              {key === firstGroup && attentionCount > 0 && (
                <button type="button" aria-pressed={onlyAttention} onClick={() => filter(!onlyAttention)}
                  className={cn(choice, onlyAttention ? chosen : [other, "font-semibold text-amber-700"])}>
                  {w("要处理", "Needs attention")}
                  <span className={cn("tabular-nums", onlyAttention ? "text-sky-700" : "text-amber-600")}>{attentionCount}</span>
                </button>
              )}
              {key === firstGroup && searchable && (
                <label className="flex h-9 w-44 min-w-0 grow items-center gap-1.5 rounded-md border border-input bg-white px-2.5 text-sm focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring sm:grow-0">
                  <Search className="size-3.5 shrink-0 text-slate-500" aria-hidden />
                  <input aria-label={searchLabel} placeholder={searchLabel} value={query} onChange={event => search(event.target.value)}
                    className="min-w-0 flex-1 bg-transparent text-xs outline-none" />
                  {query && (
                    <button type="button" aria-label={t("common.reset")} onClick={() => search("")}
                      className="rounded focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                      <X className="size-3.5 text-slate-500" aria-hidden />
                    </button>
                  )}
                </label>
              )}
              {(key === "on" || (departed && !hasOpen)) && free.length && !form ? (
                <div className="ml-auto flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
                  {more ? <p className={cn(sub, "tabular-nums")}>{more}</p> : null}
                  <Button size="sm" variant="outline" className="h-9" onPress={() => add(true)}><Plus aria-hidden className="size-4" />{w("挂售另一个 Share", "Sell another Share")}</Button>
                </div>
              ) : null}
            </div>
            {!matching.length && <Empty>{w("没有符合条件的挂售。", "No matching listings.")}</Empty>}
            {list.map(row => {
              const { offer } = row;
              const shown = listingExpanded(expanded, offer.id, visible.length, target?.id);
              return (
                <ListingRow key={offer.id} row={row} day={clock.day} expanded={shown}
                  toggle={() => expand(previous => ({ ...previous, [offer.id]: !shown }))}>
                  <Listing reviews={reviews} offer={offer} focused={offer === target && expanded[offer.id] === undefined} buyer={offer === target ? buyer : undefined}
                    spare={shares.data?.items.find(share => share.offerId === offer.id)?.spare}
                    policy={shares.data?.policy} shop={shop} changed={refresh} />
                </ListingRow>
              );
            })}
          </section>
        ) : null,
      )}
      {shares.data ? (
        <p className="flex flex-wrap items-center gap-x-3 gap-y-2 border-t border-slate-200 pt-4 text-xs leading-5 text-slate-600">
          {w("还没有账号？可以先发起拼团，凑够买家再去买。", "No account yet? Start a group and buy one once enough buyers have joined.")}
          <Button size="sm" variant="outline" className="h-9" isDisabled={rentalsPaused} onPress={startGroup}>{w("发起拼团", "Start a group")}</Button>
        </p>
      ) : null}
      {legacy.length > 0 && <OldSeats rows={legacy} onClosed={switchToDaily} />}
    </div>
  );
}

function OldSeats({ rows, onClosed }: { rows: ReturnType<typeof oldSeatRows>; onClosed: (shareId: string) => void }) {
  const w = useWords();
  const task = useTask();
  const selling = React.useContext(DailyBuyer).policy?.salesEnabled;
  const [selected, select] = React.useState<string>();
  const row = selling && rows.find((item) => item.id === selected && item.canSwitch);
  const close = () => task.run(async () => {
    if (!row) return;
    await closeShareMarketListing(row.id);
    select(undefined);
    onClosed(row.shareId);
  });
  return (
    <section id="daily-old-seats" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-old-seats-title">
      <h3 id="daily-old-seats-title" className={heading}>
        {w("旧车位", "Old seats")}<span className="ml-1.5 tabular-nums text-slate-400">{rows.length}</span>
      </h3>
      {rows.map(({ id, shareId, shareName, free, rented, canSwitch }) => (
        <div key={id} className={cn(card, "flex flex-wrap items-center justify-between gap-3")}>
          <div className="min-w-0 [overflow-wrap:anywhere]">
            <h4 className={label}>{shareName}</h4>
            <p className={cn(sub, "tabular-nums")}>{w(`${free} 个空闲 · ${rented} 个在租`, `${free} free · ${rented} rented`)}</p>
          </div>
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 sm:justify-end">
            {selling && (canSwitch ? (
              <Button size="sm" variant="outline" className="h-9 max-w-full" isDisabled={task.busy} onPress={() => { task.clear(); select(id); }}>
                {w("下架，改卖每日额度", "Close and sell daily quota")}
              </Button>
            ) : (
              <p className={sub}>{w(
                `还有 ${rented} 个在租，结束后才能改卖每日额度。`,
                rented === 1
                  ? "1 seat is still rented. You can switch when it ends."
                  : `${rented} seats are still rented. You can switch when they all end.`,
              )}</p>
            ))}
            <a className="rounded text-xs font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]"
              href={shareMarketHref({ workspace: "selling", seats: true, shareId })}>{w("查看旧车位", "Open seats")}</a>
          </div>
        </div>
      ))}
      <ConfirmAlertDialog
        open={!!row}
        busy={task.busy}
        title={w("下架，改卖每日额度？", "Close and sell daily quota?")}
        description={row && <span className="[overflow-wrap:anywhere]">{w(
          `「${row.shareName}」的空闲车位会下架，下一步设置每天卖多少。取消的话什么都不变。`,
          `The free seats on “${row.shareName}” will close. Next, set how much to sell each day. Cancel to leave everything as it is.`,
        )}</span>}
        extra={task.error ? <Alert status="danger">{task.error}</Alert> : null}
        confirmLabel={w("下架并继续", "Close and continue")}
        cancelLabel={w("取消", "Cancel")}
        onConfirm={() => void close()}
        onOpenChange={(open) => { if (!open && !task.busy) select(undefined); }}
      />
    </section>
  );
}

function Create({ reviews, approval, shares: listable, offers, policy, shop, focus, hasSeats, many, toggleMany, refresh, cancel, done }: {
  reviews: SourceReviews; approval: string; shares: Candidate[]; offers: Offer[]; policy: Policy; shop: Item[]; focus?: string;
  hasSeats: boolean; many: boolean; toggleMany: () => void; refresh: () => void; cancel?: () => void; done: () => void;
}) {
  const w = useWords();
  const task = useTask();
  const [whole, setWhole] = React.useState(false);
  const blocked = (share: Candidate) => (whole ? share.wholeBlockedReason : share.blockedReason);
  const shares = idleFirst(listable, blocked);
  const [chosenShare, choose] = React.useState(() => shares.find((share) => share.shareId === focus)?.shareId ?? shares[0].shareId);
  const share = shares.find((candidate) => candidate.shareId === chosenShare) ?? shares[0];
  const relist = relistHint(offers, share.shareId, w);
  const peers = peerRates(shop, share);
  // Taken once per Share: a refresh must not move the numbers under the seller.
  const [start, restart] = React.useState(() => startTerms(share, policy, peers));
  if (start.shareId !== share.shareId) restart(startTerms(share, policy, peers));
  const [edited, edit] = React.useState<SharedTerms & { totalDailyUsd?: number }>(() => sharedTerms(policy));
  const terms: Parts = { ...edited, totalDailyUsd: edited.totalDailyUsd ?? Math.max(start.totalDailyUsd, edited.minDailyUsd) };
  const setTerms = (next: Parts) => edit({ ...next, totalDailyUsd: next.totalDailyUsd === terms.totalDailyUsd ? edited.totalDailyUsd : next.totalDailyUsd });
  const allowWebSearch = !!share.webSearch?.pricePicos && (terms.allowWebSearch ?? true);
  const rate = useRate(start.rateMilli);
  const price = usePrice(null);
  const set = whole ? price.rate : rate.rate;
  const rents = shop.filter((item) => item.whole && !item.own && item.burnMilli == null && planName(item, w) === planName(share, w)).map((item) => item.rateMilli);
  const ending = endingHint(share.ending, useNow(), w, useClock().day);
  const [bps, setBps] = React.useState<number>();
  React.useEffect(() => {
    let active = true;
    void getCommissionPolicy().then((found) => active && setBps(found.current.rateBps)).catch(() => undefined);
    return () => {
      active = false;
    };
  }, []);
  const notice = (!whole || approval) && (
    <p className={sub}>
      {approval || w("上架后任何人都能直接买。", "Anyone can buy it right away.")}
      {!whole && w("额度不够时，系统会自动给买家退款，从你这天的收入里扣。", " If the quota runs short, buyers are refunded automatically out of that day's income.")}
    </p>
  );
  if (many) return <ListMany shares={shares} offers={offers} policy={policy} shop={shop} bps={bps} notice={notice}
    back={toggleMany} refresh={refresh} done={done} />;
  const { totalDailyUsd: total, minDailyUsd: min } = terms;
  const places = Math.floor(total / min);
  const buyers = Math.min(policy.maxBuyers, places);
  const { full, fee, net } = listingSummary([whole ? WHOLE : total], set, bps);
  const seen = Math.max(30, min);
  const list = () =>
    task.run(async () => {
      if (set === null) return;
      await daily("me/offers", "POST", { shareId: share.shareId, terms: { ...(whole ? ENTIRE : { ...terms, whole }), allowWebSearch, rateMilli: set } });
      done();
    });
  return (
    <div className="grid min-w-0 items-start gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)]">
      <section className={cn(card, "grid gap-5")} aria-labelledby="daily-create">
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
          <h2 id="daily-create" tabIndex={-1} className="text-base font-semibold text-slate-900 focus-visible:outline-offset-[-2px]">{w("挂售一个 Share", "Sell a Share")}</h2>
          {!whole && shares.filter(item => !item.blockedReason).length >= 2 && (
            <Button size="sm" variant="ghost" className="h-9" isDisabled={task.busy} onPress={toggleMany}>{w("一次挂多份", "List several at once")}</Button>
          )}
        </div>
        <fieldset className="grid gap-2">
          <legend className={cn(label, "mb-2")}>{w("怎么卖", "How to sell it")}</legend>
          <div className="grid gap-2 sm:grid-cols-2">
            {(
              [
                [false, w("按每日额度分着卖", "By daily quota"), w("最多 10 个买家，各买一份", "Up to 10 buyers, a part each")],
                [true, w("整个租出", "Rent it out whole"), w("只给一个人，一次收 30 天", "One buyer, 30 days at once")],
              ] as const
            ).map(([value, name, hint]) => (
              <label key={String(value)} className={cn("grid cursor-pointer gap-0.5 rounded-lg border px-3 py-2.5 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring", whole === value ? "border-sky-300 bg-sky-50" : "border-input bg-white hover:border-slate-400")}>
                <input type="radio" name="daily-mode" className="sr-only" checked={whole === value} onChange={() => setWhole(value)} />
                <span className="text-sm font-semibold text-slate-900">{name}</span>
                <span className={sub}>{hint}</span>
              </label>
            ))}
          </div>
        </fieldset>
        <div className="grid min-w-0 gap-2">
          <label htmlFor="daily-share" className={label}>{w("用哪个 Share", "Which Share")}</label>
          <select id="daily-share" className={cn(field, "w-full pr-8")} value={share.shareId} onChange={(event) => { choose(event.target.value); setTerms({ ...terms, allowWebSearch: undefined }); }}>
            {shares.map((candidate) => (
              <option key={candidate.shareId} value={candidate.shareId}>
                {planName(candidate, w)}（{candidate.shareName}）{blocked(candidate) ? w(" · 暂不能卖", " · not sellable") : idleText(candidate.spare, w)}
              </option>
            ))}
          </select>
          {share.clientListed ? (
            <p className={sub}>{w("这台 Client 也在整台出租。有人买下这个 Share 后，整台会暂停出租，直到买家用完。", "This Client is also listed for rent. If someone buys this Share, the Client won’t be available to rent until they finish using it.")}</p>
          ) : null}
          {ending ? <p className={cn(sub, "[overflow-wrap:anywhere]")}>{ending}</p> : null}
          {blocked(share) ? (
            <p role="status" className="text-xs leading-5 text-amber-800">
              {shareReason(blocked(share), w)}
              {hasSeats && blocked(share) === "seat_listing" && (
                <a href="#daily-old-seats" className="block w-fit rounded font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]">{w("去看旧车位", "See old seats")}</a>
              )}
            </p>
          ) : (
            <p className={cn(sub, "[overflow-wrap:anywhere]")}>
              {share.pricedModels.length
                ? w("买家能用：", "Buyers can use: ") + share.pricedModels.join(w("、", ", "))
                : w("模型跟随上游；没有平台价格的模型买家用不了。", "Models follow the upstream account; those without a platform price are not available.")}
              {share.currentIssue ? <span className="text-amber-800"> {w("现在", "Right now: ")}{shareReason(share.currentIssue, w, undefined, share.creditsUsedUp, "seller")}</span> : null}
            </p>
          )}
          <SellerSource share={share} reviews={reviews} />
        </div>
        <SellerFixedModel model={share.fixedModel} />
        {whole ? (
          <>
            <PriceField prefix="daily-new" price={price} capacity={share.capacity} />
            <Rents rents={rents} />
            <ul className={cn(sub, "grid list-disc gap-1 pl-4")}>
              <li>{w("租期内，同一个账号的其他 Share、Token 市场和免费开放都会停。", "While it is rented, the account's other Shares, Token Market and free access stop.")}</li>
              <li>{w("你在 Client 上照常能用。连接和模型测试、查额度、重新登录不计；真实请求每天 $5 以内算自查，租客看得到用量。", "Your Client keeps working. Connection and model tests, quota checks and signing in again do not count; real requests up to $5 a day count as checks, and the renter sees them.")}</li>
              <li>{w("超过 $5 不会拦你，但那天记一次私用，租客可以退掉剩余天数，次数会公开。在官方应用里用也算。", "Beyond $5 nothing is blocked, but the day is recorded as private use: the renter may leave with a refund and the count is public. The official app counts too.")}</li>
              <li>{w("中断多久退多久的钱。官方限额用完不算中断。", "Downtime is refunded by its length. A used-up official limit is not downtime.")}</li>
            </ul>
          </>
        ) : (
          <TermsFields prefix="daily-new" terms={terms} change={setTerms} rate={rate} policy={policy} peers={peers}
            reference={blocked(share) ? null : <SpareLine spare={share.spare} capacity={share.capacity} total={total} least={policy.minDailyUsd} />} />
        )}
        <SearchField support={share.webSearch} whole={whole} checked={allowWebSearch} change={value => setTerms({ ...terms, allowWebSearch: value })} />
        {notice}
        {relist && <p className={sub}>{relist}</p>}
        {task.error ? <Alert status="danger">{task.error}</Alert> : null}
        <ShareFreeUsers shareId={share.shareId} action="list" />
        <div className="flex gap-2">
          <Button variant="primary" className="min-h-11 flex-1" isDisabled={task.busy || set === null || !!blocked(share)} onPress={() => void list()}>
            {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
            {w("上架", "Put on sale")}
          </Button>
          {cancel ? <Button variant="ghost" className="min-h-11 px-5" onPress={cancel}>{w("取消", "Cancel")}</Button> : null}
        </div>
      </section>
      <section className={cn(card, "grid gap-4")} aria-labelledby="daily-preview">
        <h2 id="daily-preview" className="text-base font-semibold text-slate-900">{w("卖出后是什么样", "What it looks like when sold")}</h2>
        {whole ? null : (
          <div className="grid gap-1.5">
            <Block big total={total} sold={Array<number>(buyers).fill(total / buyers)} />
            <p className={cn(sub, "flex flex-wrap justify-between gap-x-4 tabular-nums")}>
              <span>{w(`最多 ${buyers} 个买家，平均每人 $${Math.round(total / buyers)}/天`, `Up to ${buyers} buyers, $${Math.round(total / buyers)} a day each`)}{places > policy.maxBuyers ? w(`。一个 Share 上限 ${policy.maxBuyers} 人`, `; ${policy.maxBuyers} is the limit per Share`) : ""}</span>
              <span>{w(`每天共 $${total}`, `$${total} a day`)}</span>
            </p>
          </div>
        )}
        <dl className="grid grid-cols-3 gap-3 tabular-nums">
          {(
            [
              [whole ? w("租出 30 天", "Rented for 30 days") : w("全部卖出，30 天", "All sold, 30 days"), full === null ? "—" : money(full)],
              [w("平台佣金", "Platform fee") + (bps === undefined ? "" : ` ${bps / 100}%`), fee === null ? "—" : money(-fee)],
              [w("到手", "You get"), net === null ? "—" : money(net)],
            ] as const
          ).map(([name, value]) => (
            <div key={name} className="min-w-0">
              <dt className={sub}>{name}</dt>
              <dd className="text-lg font-semibold text-slate-900 [overflow-wrap:anywhere]">{value}</dd>
            </div>
          ))}
        </dl>
        <p className={sub}>{w("每天结算一次，结算 7 天后进钱包。", "Settled every day and paid to your wallet 7 days later.")}</p>
        {whole ? (
          <div className="grid gap-2">
            <h3 className="text-xs font-semibold text-slate-600">{w("租客看到的样子", "What a renter sees")}</h3>
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-300 px-4 py-3">
              <Who offered={share}>{share.shareName}<SellerNamed source={share.source} /></Who>
              <Estimate rate={price.rate ?? 1} capacity={price.rate === null || share.source ? null : share.capacity} />
              <p className="shrink-0 text-right tabular-nums">
                <b className="block text-lg font-semibold text-slate-900">{full === null ? "—" : money(full)}</b>
                <span className={sub}>{w("30 天", "30 days")}</span>
              </p>
            </div>
          </div>
        ) : (
          <div className="grid gap-2">
            <h3 className="text-xs font-semibold text-slate-600">{w(`买家选 $${seen}/天 时看到的价格`, `What a buyer of $${seen} a day sees`)}</h3>
            <div className="flex min-w-0 items-center justify-between gap-3 rounded-lg border border-slate-300 px-4 py-3">
              <Who offered={share} tag={rate.rate === null ? null : <Discount rate={rate.rate} />}>{share.shareName}<SellerNamed source={share.source} /></Who>
              <p className="shrink-0 text-right tabular-nums">
                <b className="block text-lg font-semibold text-slate-900">{rate.rate === null ? "—" : money(cost(seen, rate.rate))}</b>
                <span className={sub}>{w("30 天", "30 days")} · {w(`${parallel(seen, policy.maxParallel)} 个同时请求`, `${parallel(seen, policy.maxParallel)} at once`)}</span>
              </p>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}

/** What the same plan rents for elsewhere. */
function Rents({ rents }: { rents: number[] }) {
  const w = useWords();
  if (!rents.length) return <p className={sub}>{w("目前没有同档位的整租可以参考。", "Nobody rents out this plan yet.")}</p>;
  const [low, high] = [Math.min(...rents), Math.max(...rents)].map((rate) => money(cost(WHOLE, rate)));
  return (
    <p className={cn(sub, "tabular-nums")}>
      {low === high ? w(`同档位有 ${rents.length} 个整租，30 天 ${low}。`, `${rents.length} of this plan for rent at ${low}.`) : w(`同档位有 ${rents.length} 个整租，30 天 ${low}～${high}。`, `${rents.length} of this plan for rent, ${low} to ${high}.`)}
    </p>
  );
}

function ListingRow({ row: { offer, attention }, day, expanded, toggle, children }: {
  row: ReturnType<typeof sellingRows>[number];
  day: (ms: number) => string;
  expanded: boolean;
  toggle: () => void;
  children: React.ReactNode;
}) {
  const w = useWords();
  const id = React.useId();
  const status = offerStatus(offer, w, true);
  const name = offer.shareName || planName(offer, w);
  const retention = listingRetention(offer, w, useClock().at);
  return (
    <div className="group/listing relative min-w-0">
      <button type="button" aria-expanded={expanded} aria-controls={id} onClick={toggle}
        aria-label={w(expanded ? "收起" : "展开", expanded ? "Collapse" : "Expand") + " " + name}
        className={cn("absolute z-10 flex cursor-pointer items-center justify-end text-slate-600 transition-colors hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
          expanded ? "right-3 top-4 size-9 justify-center rounded-lg hover:bg-slate-100 sm:right-4 sm:top-5" : "inset-0 rounded-xl pr-2 md:pr-4")}>
        <ChevronDown aria-hidden className={cn("size-4 transition-transform motion-reduce:transition-none", expanded && "rotate-180")} />
      </button>
      <div id={id}>
        {expanded ? children : (
          <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-0.5 rounded-xl border border-slate-200 bg-white py-1.5 pl-2.5 pr-8 text-xs tabular-nums text-slate-700 wrap-anywhere transition-colors group-hover/listing:bg-slate-50 md:min-h-16 md:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_minmax(6rem,0.6fr)] md:gap-x-5 md:py-3 md:pl-4 md:pr-12">
            <div className="min-w-0 max-md:col-span-full">
              <Who compact offered={offer} tag={<Tag tone={status.tone}>{status.label}</Tag>}>
                <span className="flex min-w-0 flex-wrap gap-x-2 max-md:text-[11px]">
                  <span>{offer.shareName && offer.shareName + " · "}{offer.whole ? priceOf(cost(WHOLE, offer.rateMilli), w) : discountText(offer.rateMilli, w)}</span>
                  {retention ? <span className="font-medium text-amber-800">{retention}</span>
                    : attention && <span className={cn("font-medium", attention.danger ? "text-rose-700" : "text-amber-800")}>{attention.text}</span>}
                </span>
              </Who>
            </div>
            <div className="flex min-w-0 items-center gap-1.5 max-md:text-[11px] md:grid">
              {!offer.whole && (
                <div className="w-14 shrink-0 md:w-full">
                  <Block total={Math.max(offer.totalDailyUsd, offer.soldDailyUsd)} sold={offer.soldParts} />
                </div>
              )}
              <span>{listingSales(offer, w, day)}</span>
            </div>
            <div className="flex min-w-0 items-baseline justify-end gap-x-1 text-right md:grid">
              <span className="text-slate-600 max-md:text-[11px]">{w("待进钱包", "On its way")}</span>
              <strong className="font-semibold text-slate-900 md:text-sm">{money(offer.escrowUnits)}</strong>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

export function Listing({ reviews, offer, focused, buyer, spare, policy, shop, changed }: { reviews: SourceReviews; offer: Offer; focused: boolean; buyer?: string; spare?: Candidate["spare"]; policy?: Policy; shop: Item[]; changed: () => void }) {
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  const { t, locale } = useLocaleText();
  const impact = offer.contentImpact;
  const outage = sellingOutage(offer, now, w, clock.at);
  const ending = endingNotice(offer, now, w, clock.day);
  const orderWaiting = orderWaitingNotice(offer, w, clock.at);
  const orderFailure = orderFailureNotice(offer, now, w, clock.day);
  const load = sellerLoad(offer);
  const quota = newBuyerQuota(offer, policy);
  const leftover = leftoverNotice(offer, quota, w);
  const replacesRoom = leftover && load?.advice?.kind === "room";
  const advice = !load?.advice && !offer.outage && offer.status === "active" && offer.advice ? listingAdvice(offer.advice, offer.whole, t, w) : null;
  const listed = offer.status === "active" && !offer.outage ? shop.find((item) => item.id === offer.id) : undefined;
  const amount = listed && choices(listed)[0];
  const minimum = amount ?? quota.minDailyUsd;
  const shareAmount = leftover ? undefined : advice && !advice.rows.length
    ? choices(quota)[0]
    : listed && amount && !refusal(listed, amount) ? amount : undefined;
  const share = shareAmount ? <ShareButton {...offerShare(offer, shareAmount, w)} /> : null;
  const place = React.useRef<HTMLElement>(null);
  const buyerRow = React.useRef<HTMLTableRowElement>(null);
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  // Listing mounts only while expanded. useDaily cancels both the fetch and timer on collapse.
  const { data } = useDaily<Offer>(`me/offers/${encodeURIComponent(offer.id)}`, version + offer.revision + offer.soldDailyUsd, 60_000);
  React.useEffect(() => {
    if (!focused) return;
    // Buyer tables, here and in the listings above, load later and move the row. Follow it until the seller takes over.
    const show = () => (buyerRow.current ?? place.current)?.scrollIntoView({ block: buyerRow.current ? "center" : "start" });
    show();
    const sizes = new ResizeObserver(show);
    sizes.observe(document.body);
    const taken = ["wheel", "touchstart", "pointerdown", "keydown"];
    const stop = () => {
      sizes.disconnect();
      taken.forEach((name) => window.removeEventListener(name, stop));
    };
    taken.forEach((name) => window.addEventListener(name, stop, { passive: true }));
    return stop;
  }, [focused, buyer]);
  const [editing, edit] = React.useState<ListingEdit>();
  const [closing, close] = React.useState(false);
  const [declining, decline] = React.useState<SellerSubscription>();
  const task = useTask();
  const refresh = () => {
    bump();
    changed();
  };
  const set = (action: "pause" | "resume" | "close") =>
    task.run(async () => {
      await daily(`me/offers/${offer.id}/${action}`, "POST");
      close(false);
      refresh();
    });
  const buyers = paidBuyers(data?.subscriptions ?? []);
  const renter = buyers.find((s) => s.status === "active");
  // The nominal size of a whole Share is nobody's business.
  const status = offerStatus(offer, w, true);
  const trials = (data?.subscriptions ?? []).filter((s) => s.kind === "trial" && s.status === "active").length;
  const pause = <Button size="sm" variant="outline" className="h-9 bg-white" isDisabled={task.busy} onPress={() => void set("pause")}>{t("shareMarket.load.pause")}</Button>;
  const decide = (s: SellerSubscription, declined: boolean) =>
    task.run(async () => {
      await daily(`me/subscriptions/${s.id}/decline-renewal`, "PUT", { declined });
      decline(undefined);
      refresh();
    });
  const columns: [string, (s: SellerSubscription) => React.ReactNode][] = [
    [w("买家", "Buyer"), (s) => <span title={s.buyerEmail} className="block lg:max-w-56 lg:truncate">{s.buyerEmail}</span>],
    [w("本期", "Now"), (s) => currentQuota(s, offer.whole, w, clock.day, now)],
    [w("下期", "Next"), (s) => {
      const next = nextQuota(s, offer.whole, w);
      return <>{next.text}{next.pending && <p className={sub}>{t("shareMarket.load.pending")}</p>}</>;
    }],
    [w("到期", "Ends"), (s) => s.periodEndMs ? clock.day(s.periodEndMs) : "—"],
    [w("本期已退款", "Refunded"), (s) => money(s.refundedUnits)],
    [t("shareMarket.col.actions"), (s) => {
      const late = !s.periodEndMs || s.periodEndMs - now < 72 * HOUR;
      return s.status === "active" && s.nextDailyUsd > 0 && offer.status !== "closed" && !late ? (
        <Button size="sm" variant="ghost" className="h-9" isDisabled={task.busy} onPress={() => (s.renewal?.declined ? void decide(s, false) : decline(s))}>
          {s.renewal?.declined ? w("恢复续订", "Renew again") : w("到期不续", "Do not renew")}
        </Button>
      ) : null;
    }],
  ];
  if (!offer.whole) columns.splice(2, 0, [t("shareMarket.load.average"), (s) => {
    const { average, today, idleDays } = buyerUsage(s);
    return (
      <>
        {average}
        <p className={sub}>{t("shareMarket.load.today", { today })}</p>
        {idleDays > 0 && <p className="text-xs leading-5 text-amber-800">{t("shareMarket.load.idle", { days: idleDays })}</p>}
      </>
    );
  }]);
  return (
    <article ref={place} className={cn(card, "scroll-mt-24", focused && "ring-2 ring-inset ring-sky-200")}>
      <header className="flex flex-wrap items-center justify-between gap-3 pr-10">
        <Who
          offered={offer}
          tag={<Tag tone={status.tone}>{status.label}</Tag>}
        >
          {!offer.whole && !offer.allowSevenDays && <Tag tone="idle">{t("shareMarket.term.onlyMonth")}</Tag>}
          {offer.shareName} · {offer.whole ? priceOf(cost(WHOLE, offer.rateMilli), w) : <>{discountText(offer.rateMilli, w)} · {w(`最低 $${minimum}/天`, `from $${minimum} a day`)}</>}
          {offer.uptimeMilli === null ? null : ` · ${w("近 7 天可用", "7-day uptime")} ${percent(offer.uptimeMilli)}`}
          {offer.allowWebSearch
            ? ` · ${offer.webSearch?.pricePicos ? w("可联网搜索", "Web search") : w("联网搜索暂不可用", "Web search unavailable")}`
            : offer.webSearch?.pricePicos ? ` · ${w("没开联网搜索", "Web search off")}` : null}
          <SpeedLine speed={offer.speed} showModel failures={offer.failures} ownLimits={offer.ownLimits} />
        </Who>
        {offer.status === "closed" ? null : (
          <div className="flex flex-wrap gap-2">
            {advice?.rows.length === 0 ? null : share}
            <Button size="sm" variant="outline" className="h-9" isDisabled={!policy} onPress={() => edit({})}>{w("修改", "Edit")}</Button>
            {offer.status === "paused" ? (
              <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={() => void set("resume")}>{w("恢复销售", "Resume")}</Button>
            ) : load?.pause ? null : pause}
            <Button size="sm" variant="ghost" className="h-9" onPress={() => close(true)}>{w("下架", "Close")}</Button>
          </div>
        )}
      </header>
      <SellerSource share={offer} reviews={reviews} />
      <LimitLine source={offer} context="seller" />
      {outage ? <Notice compact tone="danger" title={outage.title}>{outage.fix}</Notice> : null}
      {orderWaiting ? <Notice compact tone="warn" title={orderWaiting} /> : null}
      {orderFailure ? <Notice compact tone="warn" title={orderFailure} /> : null}
      {ending ? <Notice compact tone={ending.tone} title={ending.text} /> : null}
      {offer.whole ? (
        renter?.account ? <SelfUse s={renter} /> : offer.buyers ? null : <div className="mt-4"><Estimate rate={offer.rateMilli} capacity={offer.capacity} /></div>
      ) : (
        <div className="mt-4 grid min-w-0 gap-1.5 wrap-anywhere tabular-nums">
          <Block big total={Math.max(offer.totalDailyUsd, offer.soldDailyUsd)} sold={offer.soldParts} peak={load?.peakUsd} />
          <p className={cn(sub, "flex flex-wrap justify-between gap-x-4 tabular-nums")}>
            <span>{w("已售 ", "Sold ")}<b className="font-semibold text-slate-900">${offer.soldDailyUsd}</b>{w(`/天，${offer.buyers} 个买家`, ` a day to ${offer.buyers} buyers`)}{trials ? w(`，${trials} 人试用中`, `, ${trials} trying`) : ""}</span>
            <span>{w(leftover ? `剩 $${offer.availableDailyUsd}/天` : `还能卖 $${offer.availableDailyUsd}/天`, `$${offer.availableDailyUsd} a day left`)}</span>
          </p>
          {load && (load.days > 0 || renter) && (
            <p className={sub}>
              {t(load.days ? "shareMarket.load.usage" : "shareMarket.load.first", {
                today: usageText(load.todayPicos), avg: usageText(load.avgPicos), peak: usageText(load.peakPicos),
              })}
            </p>
          )}
          {load && (load.account.shares > 1 || (offer.capacity && !load.advice)) && (
            <p className={cn(sub, "flex flex-wrap gap-x-3")}>
              {load.account.shares > 1 && (
                <span>{t("shareMarket.load.account", { shares: load.account.shares, sold: load.account.soldDailyUsd })}</span>
              )}
              {load.account.shares > 1 && load.account.peakPicos !== "0" && !load.advice && (
                <span>{t("shareMarket.load.accountPeak", { peak: usageText(load.account.peakPicos) })}</span>
              )}
              {offer.capacity && !load.advice && <span>{t("shareMarket.load.capacity", { capacity: offer.capacity.dailyUsd })}</span>}
            </p>
          )}
          {offer.pressure && (
            <p className={cn(sub, "min-w-0 wrap-anywhere tabular-nums")}>
              {t("shareMarket.queue.seller", { ...offer.pressure, total: offer.pressure.total ?? "∞" })}
            </p>
          )}
        </div>
      )}
      {leftover && (
        <Notice compact tone="neutral" title={leftover.title} action={leftover.prefill ? (
          <Button size="sm" variant="outline" className="h-9 max-w-full whitespace-normal bg-white" onPress={() => edit(leftover.prefill)}>{leftover.action}</Button>
        ) : null}>
          {replacesRoom && offer.capacity && (
            <p>{t("shareMarket.load.capacity", { capacity: offer.capacity.dailyUsd })} · {w(`账号已挂 $${load.account.listedDailyUsd}/天`, `$${load.account.listedDailyUsd} a day listed on this account`)}</p>
          )}
        </Notice>
      )}
      {load?.advice && offer.capacity && !replacesRoom && (
        <Notice compact tone={load.advice.kind === "full" ? "warn" : "neutral"}
          title={t(`shareMarket.load.${load.advice.kind}`, {
            peak: usageText(load.account.peakPicos), sold: load.account.soldDailyUsd, listed: load.account.listedDailyUsd,
            capacity: offer.capacity.dailyUsd, add: load.advice.kind === "room" ? load.advice.addDailyUsd : 0,
          })}
          action={load.pause ? pause : load.prefill ? (
            <Button size="sm" variant="outline" className="h-9 bg-white" isDisabled={!policy} onPress={() => edit(load.prefill)}>{t("shareMarket.load.raise")}</Button>
          ) : null}
        />
      )}
      {impact ? (
        <Notice title={changeText(impact.changes, t, locale, true)}>
          {t("shareMarket.change.impact", { buyers: impact.buyers, amount: money(impact.refundUnits) })}{locale === "zh-CN" ? "" : " "}
          {impact.exitAtMs === null ? t("shareMarket.change.paused") : impact.exitAtMs <= now
            ? t("shareMarket.change.now")
            : t("shareMarket.change.deadline", { time: clock.at(impact.exitAtMs) })}{locale === "zh-CN" ? "" : " "}
          {t(impact.changes.some(d => d.kind === "answered") ? "shareMarket.change.answeredWindow" : "shareMarket.change.restore")}
        </Notice>
      ) : null}
      {advice ? (
        <Notice compact tone="neutral" title={advice.title} action={advice.rows.length ? null : share}>
          {advice.rows.length ? (
            <ul className="mt-1 grid gap-1.5">
              {advice.rows.map(({ text, action, prefill }) => (
                <li key={action ?? text} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
                  <span className="min-w-0 flex-1 basis-64 tabular-nums [overflow-wrap:anywhere]">{text}</span>
                  {prefill ? <Button size="sm" variant="outline" className="h-9" isDisabled={!policy} onPress={() => edit(prefill)}>{action}</Button> : null}
                </li>
              ))}
            </ul>
          ) : advice.empty}
        </Notice>
      ) : null}
      <dl className="mt-4 grid grid-cols-3 gap-3 border-t border-slate-200 pt-3 wrap-anywhere tabular-nums">
        {(
          [
            [w("待进钱包", "On its way"), offer.escrowUnits],
            [w("已进钱包", "Paid out"), offer.creditedUnits],
            [w("退给买家", "Refunded"), offer.refundedUnits],
          ] as const
        ).map(([name, value]) => (
          <div key={name}>
            <dt className={sub}>{name}</dt>
            <dd className="flex flex-wrap items-baseline gap-x-2 text-sm font-semibold text-slate-900">
              {money(value)}
            </dd>
          </div>
        ))}
        {offer.coverUnits && BigInt(offer.coverUnits) > 0n && (
          <div className="col-span-full flex flex-wrap items-baseline gap-x-2 text-sm">
            <dt className={sub}>{t("market.platformCover")}</dt>
            <dd className="font-semibold text-slate-900">{money(offer.coverUnits)}</dd>
          </div>
        )}
      </dl>
      {buyers.length ? <BuyerTable buyers={buyers} columns={columns} buyer={buyer} buyerRow={buyerRow} /> : null}
      <DepartedBuyers rows={data?.departed} total={data?.departedTotal} w={w} day={clock.day} buyer={buyer} buyerRow={buyerRow} />
      {task.error ? <Alert status="danger" className="mt-3">{task.error}</Alert> : null}
      {editing && policy ? (
        <Edit offer={offer} initial={editing} detail={data} spare={spare} policy={policy} peers={peerRates(shop, offer)}
          close={() => edit(undefined)} done={() => { edit(undefined); refresh(); }} />
      ) : null}
      <ConfirmAlertDialog
        open={closing}
        busy={task.busy}
        title={offer.whole ? w("下架这个整租？", "Close this listing?") : w("下架这块额度？", "Close this listing?")}
        description={closeListingDescription(offer, w)}
        confirmLabel={w("下架", "Close")}
        cancelLabel={w("先不下架", "Keep it")}
        onConfirm={() => void set("close")}
        onOpenChange={close}
      />
      <ConfirmAlertDialog
        open={!!declining}
        busy={task.busy}
        title={w("到期不再续给这位买家？", "Stop renewing for this buyer?")}
        description={w(`${declining?.buyerEmail ?? ""} 用到 ${declining?.periodEndMs ? clock.day(declining.periodEndMs) : ""} 为止。我们会通知对方，到期前 72 小时以前都可以恢复。`, `${declining?.buyerEmail ?? ""} keeps it until ${declining?.periodEndMs ? clock.day(declining.periodEndMs) : ""} and is told now. You can undo this until 72 hours before.`)}
        confirmLabel={w("到期不续", "Do not renew")}
        cancelLabel={w("取消", "Cancel")}
        onConfirm={() => declining && void decide(declining, true)}
        onOpenChange={(open) => !open && decline(undefined)}
      />
    </article>
  );
}

/** How much of the allowance for checks is left today, before it matters. */
function SelfUse({ s }: { s: SellerSubscription }) {
  const w = useWords();
  const clock = useClock();
  const rental = s.account!;
  return (
    <div className="mt-4 grid gap-1 rounded-lg bg-slate-50 px-4 py-3 text-sm leading-6 text-slate-700">
      <p className="tabular-nums">
        {w("你今天自查用了 ", "Your own checks today: ")}
        <b className="font-semibold text-slate-900">{selfUse(rental, w)}</b>
        {rental.today ? w(`；租客今天用了 $${used(rental.today.renterPicos).toFixed(2)}`, `; the renter used $${used(rental.today.renterPicos).toFixed(2)}`) : ""}
      </p>
      <p className={sub}>{w("超出会记一次私用，租客可以退掉剩余天数。连接和模型测试、查额度、重新登录不计。", "Going over is recorded as private use and lets the renter leave with a refund. Connection and model tests, quota checks and signing in again do not count.")}</p>
      {rental.violations.length ? (
        <p className="text-xs leading-5 text-amber-800">{w("本次租期已记：", "Recorded during this rental: ")}{rental.violations.map((v) => `${clock.day(v.day * DAY)} ${violationText(v.source, w)}`).join(w("、", ", "))}</p>
      ) : null}
    </div>
  );
}

export function Edit({ offer, initial, detail, spare, policy, peers, close, done }: { offer: Offer; initial: ListingEdit; detail?: Offer; spare?: Candidate["spare"]; policy: Policy; peers: number[]; close: () => void; done: () => void }) {
  const w = useWords();
  const task = useTask();
  const [terms, setTerms] = React.useState<Parts>({ allowWebSearch: offer.allowWebSearch, allowSevenDays: offer.allowSevenDays, totalDailyUsd: initial.totalDailyUsd ?? offer.totalDailyUsd, minDailyUsd: initial.minDailyUsd ?? offer.minDailyUsd, trialEnabled: initial.trialEnabled ?? offer.trialEnabled });
  const [listedRate] = React.useState(initial.rateMilli ?? offer.rateMilli);
  const rate = useRate(listedRate);
  const price = usePrice(initial.rateMilli ?? offer.rateMilli);
  const set = offer.whole ? price.rate : rate.rate;
  const { t } = useLocaleText();
  const impact = detail?.revision === offer.revision ? renewalLoss(detail, set) : undefined;
  return (
    <Dialog
      title={w("修改挂售", "Edit the listing")}
      subtitle={`${planName(offer, w)} · ${offer.shareName ?? ""}`}
      close={close}
      footer={
        <>
          <Button variant="ghost" className="min-h-11 px-5" onPress={close}>{w("取消", "Cancel")}</Button>
          <Button
            variant="primary"
            className="min-h-11 px-5"
            isDisabled={task.busy || set === null}
            onPress={() => void task.run(async () => { await daily("me/offers/" + offer.id, "PATCH", { terms: { ...(offer.whole ? ENTIRE : { ...terms, whole: false }), allowWebSearch: terms.allowWebSearch, rateMilli: set }, revision: offer.revision }); done(); })}
          >
            {w("保存", "Save")}
          </Button>
        </>
      }
    >
      <SellerFixedModel model={offer.fixedModel} />
      {offer.whole ? (
        <PriceField prefix="daily-edit" price={price} capacity={offer.capacity} />
      ) : (
        <TermsFields prefix="daily-edit" terms={terms} change={setTerms} rate={rate} policy={policy} peers={peers} editing={offer}
          reference={spare
            ? <SpareLine spare={spare} capacity={offer.capacity} total={terms.totalDailyUsd} least={policy.minDailyUsd} own={Math.max(offer.totalDailyUsd, offer.soldDailyUsd)} />
            : <CapacityLine capacity={offer.capacity} />}>
          {impact ? <p className="text-xs leading-5 text-slate-800 tabular-nums">{renewalLossText(impact.count, impact.loss, t)}</p> : null}
        </TermsFields>
      )}
      <SearchField support={offer.webSearch} whole={offer.whole} checked={!!terms.allowWebSearch} change={value => setTerms({ ...terms, allowWebSearch: value })} />
      <p className={sub}>{w("开启后已有买家也能用。关闭后已有买家可用到本期结束。", "Turning this on includes current buyers. Turning it off takes effect for them at renewal.")}</p>
      <p className={sub}>
        {offer.whole
          ? w("新价格只影响新订单。现在的租客本期不变，下期按到期前 72 小时的价格续订；涨价要对方确认，不确认就到期结束。", "The new price applies to new orders. The present renter keeps this period and renews at the price that stands 72 hours before it ends; a rise needs their consent.")
          : t("shareMarket.term.seller")}
        {!offer.whole && terms.totalDailyUsd < offer.soldDailyUsd ? w(`已售 $${offer.soldDailyUsd}/天，高于新的总额，已有买家不受影响，只是不再接新订单。`, ` $${offer.soldDailyUsd} a day is already sold; those buyers keep it.`) : ""}
      </p>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}
