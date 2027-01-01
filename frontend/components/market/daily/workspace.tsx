"use client";

import * as React from "react";
import { Alert } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { AccountNotice } from "../account-notice";
import { linkedItem, signInTarget, useMissing } from "../personal-link";
import { MarketHeader, marketPage } from "@/components/market/market-header";
import { publicPages } from "@/lib/public-pages";
import { getShareMarketOwnedListings, getShareMarketSubscriptions } from "@/lib/api";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { replaceCurrentSearch } from "@/lib/url-search";
import { isHistorySubscription } from "@/components/dashboard/share-market/subscription-utils";
import { lazyModule } from "@/components/common/lazy-module";
import { DailyBuyer, loginRequested, useDaily, useWords } from "./common";
import type { TokenPause } from "../token/common";
import type { Buy as BuyComponent, Trial as TrialComponent } from "./checkout";
import type { Manage as ManageComponent } from "./manage";
import { joined, poolDeadline, poolFull, refusal, runningPool, WHOLE, type Catalog, type Item, type Pool, type Pools, type RenewalSummary, type Term, type Subscription, type Usual } from "./model";
import type { Groups as GroupsComponent } from "./pools";
import { marketTarget, offerParams, poolParams, takeIntent, viewOf, type View } from "./route";
import type { Selling as SellingComponent } from "./selling";
import { Shop } from "./shop";
import { isEmptyShop } from "./shop-summary";
import type { Subscriptions as SubscriptionsComponent } from "./subscriptions";
import { openingTool } from "./tools";

type BuyProps = React.ComponentProps<typeof BuyComponent>;
type TrialProps = React.ComponentProps<typeof TrialComponent>;
type ManageProps = React.ComponentProps<typeof ManageComponent>;
type GroupsProps = React.ComponentProps<typeof GroupsComponent>;
type SellingProps = React.ComponentProps<typeof SellingComponent>;
type SubscriptionsProps = React.ComponentProps<typeof SubscriptionsComponent>;
const [LazyBuy] = lazyModule<BuyProps>(async () => (await import("./checkout")).Buy);
const [LazyTrial] = lazyModule<TrialProps>(async () => (await import("./checkout")).Trial);
const [LazyManage] = lazyModule<ManageProps>(async () => (await import("./manage")).Manage);
const [LazyGroups] = lazyModule<GroupsProps>(async () => (await import("./pools")).Groups);
const [LazySelling] = lazyModule<SellingProps>(async () => (await import("./selling")).Selling);
const [LazySubscriptions] = lazyModule<SubscriptionsProps>(async () => (await import("./subscriptions")).Subscriptions);

export type CatalogState = { data?: Catalog; loading: boolean; error?: string; refresh: () => void };

/** A tool named in the address outlives every other change of it. */
function replaceQuery(next: URLSearchParams) {
  replaceCurrentSearch((query) => {
    const tool = query.get("tool");
    for (const key of [...query.keys()]) query.delete(key);
    next.forEach((value, key) => query.append(key, value));
    if (tool !== null && !query.has("tool")) query.set("tool", tool);
  });
}

const REMEMBERED_TOOL = "tokenswitch_router_daily_tool_v1";
/** The buyer's tool, for the shop, the groups and every checkout. It only
 * decides what is shown and never reaches the server. */
function useTool(address: string) {
  // `picked` here on the page, unlike one that came with it, also hides a linked offer.
  const [tool, set] = React.useState({ value: "", picked: false });
  React.useEffect(() => {
    const search = new URLSearchParams(window.location.search);
    let remembered: string | null = null;
    try {
      remembered = localStorage.getItem(REMEMBERED_TOOL);
    } catch {
      // Without storage the choice lasts as long as the page.
      if (!search.has("tool")) return;
    }
    set({ value: openingTool(search, remembered), picked: false });
  }, [address]);
  const pick = (value: string) => {
    set({ value, picked: true });
    // Otherwise a reload would bring the tool of the link back.
    replaceCurrentSearch((query) => query.delete("tool"));
    try {
      localStorage.setItem(REMEMBERED_TOOL, value);
    } catch {
      /* The choice is only a convenience. */
    }
  };
  return { ...tool, pick };
}

export function RentalPauseNotice({ view }: { view: View }) {
  const { t } = useLocaleText();
  const { rentalsPaused, items } = React.useContext(DailyBuyer);
  if (!rentalsPaused || view === "manage" || (view === "mine" && !items?.length)) return null;
  return <Alert status="warning">{t(view === "selling" ? "market.rentalsPausedSeller" : "market.rentalsPaused")}</Alert>;
}

export function DailyMarket({ catalog, params }: { catalog: CatalogState; params: URLSearchParams }) {
  const w = useWords();
  const { session, loading: authLoading } = useAuth();
  const authed = !!session?.authenticated;
  const owner = authed && !!session?.isAdmin;
  const rentalsPaused = !!catalog.data?.rentalsPaused;
  const selling = !!catalog.data?.policy.salesEnabled;
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const mine = useDaily<{ items: Subscription[]; renewalSummary: RenewalSummary | null; tokenPaused: TokenPause | null }>(authed ? "me/subscriptions" : null, version, 15_000);
  const usual = useDaily<Usual>(authed ? "me/usual" : null);
  const pools = useDaily<Pools>(authed ? "pools" : "pools?guest", version, 30_000);
  const [groupDialog, setGroupDialog] = React.useState<"start" | Pool>();
  const seats = useSeats(authed);
  // Login remounts the workspace. A same-page history edit isn't reflected in Next's params.
  const address = params.toString();
  const [query, setQuery] = React.useState(() => new URLSearchParams(typeof window === "undefined" ? address : window.location.search));
  const tool = useTool(address);
  const target = marketTarget(query, catalog.data?.items);
  const [pickedDaily, want] = React.useState<number>();
  const [pickedWhole, rentWhole] = React.useState<boolean>();
  const wanted = pickedDaily ?? target.dailyUsd ?? 30;
  const whole = pickedWhole ?? target.whole;
  const [buying, buy] = React.useState<Item>();
  const [trying, tryOut] = React.useState<Item>();
  const [buyLinkFailed, setBuyLinkFailed] = React.useState(false);
  const [buyStart, setBuyStart] = React.useState<"now" | "next">();
  const [buyDays, setBuyDays] = React.useState<Term>();
  const openBuy = React.useCallback((item: Item, start?: "now" | "next", days?: Term) => {
    setBuyDays(days);
    setBuyLinkFailed(false);
    setBuyStart(start);
    buy(item);
  }, []);
  const closeBuy = () => {
    const next = new URLSearchParams(window.location.search);
    takeIntent(next);
    replaceQuery(next);
    setQuery(next);
    want(marketTarget(next).dailyUsd ?? wanted);
    buy(undefined);
  };
  const focus = query.get("daily") ?? "";
  const subscription = linkedItem(focus, mine);
  const missingSubscription = useMissing(focus, subscription === undefined ? undefined : subscription === null);
  const running = mine.data?.items.filter((s) => s.status !== "ended" && s.status !== "closing").length;
  const items: { id: View; label: React.ReactNode; ariaLabel: string }[] = [{ id: "catalog", label: w("选购", "Shop"), ariaLabel: w("选购", "Shop") }];
  const waiting = pools.data?.items.filter(runningPool);
  items.push({
    id: "pools",
    ariaLabel: w("拼团", "Groups"),
    label: <>{w("拼团", "Groups")}<Count of={waiting?.length} /></>,
  });
  if (authed)
    items.push(
      {
        id: "mine",
        ariaLabel: w("我的订阅", "My subscriptions"),
        label: <>{w("我的订阅", "My subscriptions")}<Count of={running} /></>,
      },
    );
  items.push({ id: "selling", label: w("挂售", "Sell"), ariaLabel: w("挂售", "Sell") });
  if (owner) items.push({ id: "manage", label: w("管理", "Manage"), ariaLabel: w("管理", "Manage") });
  const requested = viewOf(query);
  const signInFor = !authed && signInTarget("share", query);
  const view = signInFor ? "catalog" : items.find((item) => item.id === requested)?.id ?? "catalog";
  const { linked, gone } = target;

  React.useEffect(() => {
    const next = new URLSearchParams(window.location.search);
    const { dailyUsd, whole, offer } = marketTarget(next);
    setQuery(next);
    setBuyLinkFailed(false);
    if (dailyUsd) want(dailyUsd);
    if (dailyUsd || whole) rentWhole(whole);
    if (offer && !dailyUsd && !whole) {
      want(undefined);
      rentWhole(undefined);
    }
  }, [address]);

  // Consume a press only once the viewer's own list is ready. The dialog
  // still requires a separate confirmation to reserve, pay or start a trial.
  React.useEffect(() => {
    if (!authed || authLoading || buying || trying || groupDialog) return;
    const next = new URLSearchParams(window.location.search);
    const intent = takeIntent(next);
    if (!intent || !catalog.data || (intent.action === "join" && !pools.data)) return;
    replaceQuery(next);
    setQuery(next);
    if (catalog.data.rentalsPaused) return;
    if (intent.action === "join") {
      const pool = pools.data?.items.find((entry) => entry.id === intent.pool);
      if (pool && runningPool(pool) && poolDeadline(pool) > Date.now() && !pool.own && !joined(pool) && !pool.blockedReason && !poolFull(pool))
        setGroupDialog(pool);
      return;
    }
    const item = catalog.data?.items.find((entry) => entry.id === intent.offerId);
    if (!item || item.own || item.subscriptionId || (intent.whole !== undefined && item.whole !== intent.whole) ||
        refusal(item, item.whole ? WHOLE : intent.dailyUsd) || (intent.action === "trial" && !item.trial)) {
      setBuyLinkFailed(true);
      return;
    }
    want(intent.dailyUsd);
    rentWhole(item.whole);
    if (intent.action === "trial") tryOut(item);
    else openBuy(item, intent.start, intent.days);
  }, [address, authed, authLoading, buying, trying, groupDialog, catalog.data, pools.data, openBuy]);

  const signIn = (intent: "buy" | "trial" | "join", next: URLSearchParams) => {
    next.set("intent", intent);
    if (intent === "join") next.set("dailyUsd", String(wanted));
    replaceQuery(next);
    setQuery(next);
    loginRequested();
  };
  const show = (next: View, subscription = "") => {
    // Changing a tab does not navigate through Next, which owns the page title.
    if (target.pool || target.offer) document.title = publicPages["/share-market/"].title;
    const query = new URLSearchParams();
    if (next !== "catalog") query.set("view", next);
    if (subscription) query.set("daily", subscription);
    setBuyLinkFailed(false);
    setQuery(query);
    replaceQuery(query);
  };
  const clearAdjust = React.useCallback(() => {
    const next = new URLSearchParams(window.location.search);
    next.delete("adjust");
    replaceQuery(next);
    setQuery(next);
  }, []);
  const changed = () => {
    bump();
    catalog.refresh();
  };
  const intro = {
    catalog: isEmptyShop(catalog) ? "" : w("选好每天要用多少，直接比 30 天的价格。", "Say how much you need a day and compare what 30 days cost."),
    pools: w("凑够人，车主才去买账号。没成团或没按时上线，冻结的钱全额退回。", "The seller buys the account once enough buyers have joined. If it does not happen, all reserved money is released."),
    mine: w("看用量，改额度，用不了的时间自动退款。", "Watch your usage, change the quota. Downtime is refunded by itself."),
    selling: w("把一个 Share 每天的额度分着卖，或者整个租给一个人。", "Sell a Share's daily quota in parts, or rent all of it to one buyer."),
    manage: w("开关、上限和申诉。", "The switch, the limits and claims."),
  };
  const legacy = (href: string, text: string) => (
    <p className="border-t border-slate-200 pt-4 text-xs leading-5 text-slate-600">
      {text}{" "}
      <a className="font-medium text-accent hover:underline" href={href}>{w("查看旧车位", "Open seats")}</a>
    </p>
  );
  return (
    <DailyBuyer.Provider value={{ rentalsPaused, tokenPaused: mine.data?.tokenPaused, items: mine.data?.items, policy: catalog.data?.policy, usual: authLoading ? { loading: true } : usual, hourly: catalog.data?.hourly }}>
    <main className={marketPage}>
      <MarketHeader<View>
        title={w(publicPages["/share-market/"].zhName, publicPages["/share-market/"].name)}
        intro={intro[view]}
        view={view}
        items={items}
        show={(next) => next !== view && show(next)}
        signIn={authed || signInFor || view === "selling" ? undefined : w("登录后购买或挂售", "Sign in to buy or sell")}
      />
      {!authLoading && signInFor && <AccountNotice signIn={signInFor} />}
      <RentalPauseNotice view={view} />
      {catalog.data && !selling ? (
        <Alert status="warning">
          {w("销售还没有开启，这些页面目前只有管理员能看到。其他人看到的还是原来的 Share 市场。", "Sales are off: only administrators see these pages. Everyone else sees the seat market.")}
        </Alert>
      ) : null}
      {view === "catalog" ? (
        <>
          {gone || buyLinkFailed ? (
            <p role="status" className="rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm text-slate-700">
              {gone ? w("这个商品已下架。", "This listing is gone.") : w("这个挂售现在买不了，下面是同额度的其他选择。", "That offer can't be bought right now. Here are others for the same amount.")}
            </p>
          ) : null}
          <Shop
            key={linked ? target.dailyUsd : undefined}
            data={catalog.data}
            loading={catalog.loading}
            error={catalog.error}
            refresh={changed}
            recruiting={pools.error ? 0 : waiting?.filter((pool) => pool.status === "open" && !poolFull(pool) && poolDeadline(pool) > Date.now()).length ?? 0}
            openPools={() => show("pools")}
            linkedOffer={linked?.id}
            wanted={whole ? WHOLE : wanted}
            whole={whole}
            linkedFamily={query.get("family") ?? ""}
            tool={tool.value}
            pickTool={tool.pick}
            keepLinked={!tool.picked}
            want={(daily) => { rentWhole(false); want(daily); }}
            rentWhole={() => rentWhole(true)}
            buy={(item) => {
              const days = item.id === linked?.id && item.allowSevenDays ? target.days : undefined;
              if (authed) openBuy(item, undefined, days);
              else signIn("buy", offerParams(item, wanted, days));
            }}
            tryOut={(item) => authed ? tryOut(item) : signIn("trial", offerParams(item, wanted))}
            openMine={(id) => show("mine", id)}
          />
        </>
      ) : view === "pools" ? (
        <LazyGroups
          data={pools.data}
          loading={pools.loading}
          error={pools.error}
          wanted={wanted}
          tool={tool.value}
          shop={catalog.data?.items ?? []}
          linkedPool={target.pool}
          dialog={groupDialog}
          open={(next) => {
            if (!next || authed) setGroupDialog(next);
            else if (next === "start") loginRequested();
            else signIn("join", poolParams(next.id));
          }}
          changed={changed}
          openMine={(id) => show("mine", id)}
          openSelling={() => show("selling")}
        />
      ) : view === "mine" ? (
        <>
          {missingSubscription && (
            <AccountNotice missing={w(
              "当前账号里没找到这份订阅，它可能属于你的另一个账号。",
              "This subscription isn't in the current account. It may belong to another account of yours.",
            )} />
          )}
          <LazySubscriptions
            summary={mine.data?.renewalSummary}
            loading={mine.loading}
            error={mine.error}
            focus={focus || undefined}
            changed={changed}
            offers={catalog.data?.items ?? []}
            open={(id) => show("mine", id)}
            autoAdjust={query.get("adjust")}
            adjustHandled={clearAdjust}
            shop={() => show("catalog")}
            buy={(offerId) => {
              const item = catalog.data?.items.find((found) => found.id === offerId);
              show("catalog");
              if (item && item.availableDailyUsd >= item.minDailyUsd) openBuy(item);
            }}
          />
          {seats.rented ? legacy(shareMarketHref({ workspace: "catalog", seats: true }) + "&scope=mine", w(`你还有 ${seats.rented} 个旧车位在租，按原来的规则用到结束。`, `You still rent ${seats.rented} seats under their old rules.`)) : null}
        </>
      ) : view === "selling" ? (
        <LazySelling
          authed={authed}
          shop={catalog.data?.items ?? []}
          focus={query.get("focus") ?? undefined}
          buyer={query.get("buyer") || undefined}
          changed={changed}
          startGroup={() => { setGroupDialog("start"); show("pools"); }}
          legacy={seats.listed ? legacy(shareMarketHref({ workspace: "selling", seats: true }), w("你还有旧车位挂售。", "You still have seats listed.")) : null}
        />
      ) : (
        <>
          <LazyManage changed={changed} />
          {legacy("/share-market/?view=audit", w("旧车位的审计记录在原来的页面。", "The audit trail of seats is on the old page."))}
        </>
      )}
      {buying ? <LazyBuy key={buying.id} item={buying} tool={tool.value} trialUsd={buying.trial && catalog.data ? catalog.data.policy.trialUsdMicros / 1_000_000 : undefined} wanted={wanted} initialStart={buyStart} initialDays={buyDays} close={closeBuy} done={(id) => { buy(undefined); changed(); show("mine", id); }} /> : null}
      {trying && catalog.data ? <LazyTrial item={trying} tool={tool.value} policy={catalog.data.policy} close={() => tryOut(undefined)} done={() => { tryOut(undefined); changed(); show("mine"); }} /> : null}
    </main>
    </DailyBuyer.Provider>
  );
}

function Count({ of }: { of?: number }) {
  return of ? <span className="ml-1.5 tabular-nums text-slate-500">{of}</span> : null;
}

/** Seats somebody still has under the old product. */
function useSeats(authed: boolean) {
  const [seats, set] = React.useState({ rented: 0, listed: 0 });
  React.useEffect(() => {
    if (!authed) return;
    const controller = new AbortController();
    void getShareMarketSubscriptions(controller.signal, undefined, 50)
      .then(({ subscriptions }) => set((old) => ({ ...old, rented: subscriptions.filter((s) => !isHistorySubscription(s.status)).length })))
      .catch(() => undefined);
    void getShareMarketOwnedListings(controller.signal)
      .then(({ listings }) => set((old) => ({ ...old, listed: listings.length })))
      .catch(() => undefined);
    return () => controller.abort();
  }, [authed]);
  return seats;
}
