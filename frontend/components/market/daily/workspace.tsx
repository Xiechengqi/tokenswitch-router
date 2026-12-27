"use client";

import * as React from "react";
import { Alert } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { MarketHeader, marketPage } from "@/components/market/market-header";
import { publicPages } from "@/lib/public-pages";
import { getShareMarketOwnedListings, getShareMarketSubscriptions } from "@/lib/api";
import { shareMarketHref } from "@/lib/dashboard-nav";
import { replaceCurrentSearch } from "@/lib/url-search";
import { isHistorySubscription } from "@/components/dashboard/share-market/subscription-utils";
import { useDaily, useWords } from "./common";
import { Buy, Trial } from "./checkout";
import { Manage } from "./manage";
import { refusal, WHOLE, type Catalog, type Item, type Pools, type RenewalSummary, type Subscription } from "./model";
import { Groups } from "./pools";
import { buyDeepLinkOf, viewOf, type View } from "./route";
import { Selling } from "./selling";
import { Shop } from "./shop";
import { Subscriptions } from "./subscriptions";

export type CatalogState = { data?: Catalog; loading: boolean; error?: string; refresh: () => void };

export function DailyMarket({ catalog, params }: { catalog: CatalogState; params: URLSearchParams }) {
  const w = useWords();
  const { session, loading: authLoading } = useAuth();
  const authed = !!session?.authenticated;
  const owner = authed && !!session?.isAdmin;
  const selling = !!catalog.data?.policy.salesEnabled;
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const mine = useDaily<{ items: Subscription[]; renewalSummary: RenewalSummary | null }>(authed ? "me/subscriptions" : null, version, 15_000);
  const pools = useDaily<Pools>(authed ? "pools" : "pools?guest", version, 30_000);
  const [starting, start] = React.useState(false);
  const seats = useSeats(authed);
  const [wanted, want] = React.useState(() => {
    const daily = Number.parseInt(params.get("dailyUsd") ?? "", 10);
    return Number.isSafeInteger(daily) && daily >= 5 && daily <= 100000 ? daily : 30;
  });
  const [whole, rentWhole] = React.useState(() => params.get("whole") === "1");
  const [linkedFamily, setLinkedFamily] = React.useState(() => params.get("family") ?? "");
  const [buying, buy] = React.useState<Item>();
  const [trying, tryOut] = React.useState<Item>();
  const [buyLinkFailed, setBuyLinkFailed] = React.useState(false);
  const [buyLink, setBuyLink] = React.useState(() => buyDeepLinkOf(params));
  const [buyStart, setBuyStart] = React.useState<"now" | "next">();
  const openBuy = React.useCallback((item: Item, start?: "now" | "next") => {
    setBuyLinkFailed(false);
    setBuyStart(start);
    buy(item);
  }, []);
  // `buy`/`start` are consumed once they have selected the checkout; a reload
  // must not order again, and the buyer still has to press Pay.
  React.useEffect(() => {
    if (!buyLink) return;
    replaceCurrentSearch((query) => {
      query.delete("buy");
      query.delete("start");
    });
  }, [buyLink]);
  const [focus, setFocus] = React.useState(params.get("daily") ?? "");
  const [adjustTarget, setAdjustTarget] = React.useState(() => (params.get("adjust") === "1" ? params.get("daily") ?? "" : ""));
  const running = mine.data?.items.filter((s) => s.status !== "ended" && s.status !== "closing").length;
  const items: { id: View; label: React.ReactNode; ariaLabel: string }[] = [{ id: "catalog", label: w("选购", "Shop"), ariaLabel: w("选购", "Shop") }];
  const waiting = pools.data?.items.filter((pool) => pool.status === "open" || pool.status === "reached").length;
  items.push({
    id: "pools",
    ariaLabel: w("拼团", "Groups"),
    label: <>{w("拼团", "Groups")}{waiting ? <span className="ml-1.5 tabular-nums text-slate-500">{waiting}</span> : null}</>,
  });
  if (authed)
    items.push(
      {
        id: "mine",
        ariaLabel: w("我的订阅", "My subscriptions"),
        label: <>{w("我的订阅", "My subscriptions")}{running ? <span className="ml-1.5 tabular-nums text-slate-500">{running}</span> : null}</>,
      },
    );
  items.push({ id: "selling", label: w("挂售", "Sell"), ariaLabel: w("挂售", "Sell") });
  if (owner) items.push({ id: "manage", label: w("管理", "Manage"), ariaLabel: w("管理", "Manage") });
  const [requested, setView] = React.useState<View>(() => viewOf(params));
  const view = items.find((item) => item.id === requested)?.id ?? "catalog";
  React.useEffect(() => {
    const linked = buyDeepLinkOf(params);
    if (linked) setBuyLink(linked);
  }, [params]);
  React.useEffect(() => {
    if (!buyLink || buying || trying || !catalog.data || view !== "catalog" || authLoading || !authed) return;
    const item = catalog.data.items.find((found) => found.id === buyLink.offerId);
    const amount = item?.whole ? WHOLE : buyLink.dailyUsd;
    if (item && !item.own && !item.subscriptionId && refusal(item, amount) === null) {
      want(buyLink.dailyUsd);
      rentWhole(!!item.whole);
      openBuy(item, buyLink.start);
    } else setBuyLinkFailed(true);
    setBuyLink(null);
  }, [buyLink, catalog.data, buying, trying, authed, authLoading, view, openBuy]);
  // A notification opened while the page is up only changes the address.
  const address = params.toString();
  React.useEffect(() => {
    const now = new URLSearchParams(address);
    setView(viewOf(now));
    setFocus(now.get("daily") ?? "");
    setAdjustTarget(now.get("adjust") === "1" ? now.get("daily") ?? "" : "");
    // A deep link's quota wins over whatever the buyer last looked at.
    const daily = Number.parseInt(now.get("dailyUsd") ?? "", 10);
    if (Number.isSafeInteger(daily) && daily >= 5 && daily <= 100000) {
      want(daily);
      rentWhole(false);
    }
    if (now.get("whole") === "1") rentWhole(true);
    // The provider filter lives in the shop; the deep link's value wins.
    setLinkedFamily(now.get("family") ?? "");
  }, [address]);
  const show = (next: View, subscription = "") => {
    setView(next);
    setFocus(subscription);
    setAdjustTarget("");
    replaceCurrentSearch((query) => {
      for (const key of [...query.keys()]) query.delete(key);
      if (next !== "catalog") query.set("view", next);
      if (subscription) query.set("daily", subscription);
    });
  };
  const clearAdjust = React.useCallback(() => {
    setAdjustTarget("");
    replaceCurrentSearch((query) => query.delete("adjust"));
  }, []);
  const changed = () => {
    bump();
    catalog.refresh();
  };
  const intro = {
    catalog: w("选好每天要用多少，直接比 30 天的价格。", "Say how much you need a day and compare what 30 days cost."),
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
    <main className={marketPage}>
      <MarketHeader<View>
        title={w(publicPages["/share-market/"].zhName, publicPages["/share-market/"].name)}
        intro={intro[view]}
        view={view}
        items={items}
        show={(next) => next !== view && show(next)}
        signIn={authed || view === "selling" ? undefined : w("登录后购买或挂售", "Sign in to buy or sell")}
      />
      {catalog.data && !selling ? (
        <Alert status="warning">
          {w("销售还没有开启，这些页面目前只有管理员能看到。其他人看到的还是原来的 Share 市场。", "Sales are off: only administrators see these pages. Everyone else sees the seat market.")}
        </Alert>
      ) : null}
      {view === "catalog" ? (
        <>
        {buyLinkFailed ? (
          <p role="status" className="rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm text-slate-700">
            {w("这个挂售现在买不了，下面是同额度的其他选择。", "That offer can't be bought right now. Here are others for the same amount.")}
          </p>
        ) : null}
        <Shop
          data={catalog.data}
          loading={catalog.loading}
          error={catalog.error}
          refresh={catalog.refresh}
          authed={authed}
          wanted={whole ? WHOLE : wanted}
          whole={whole}
          linkedFamily={linkedFamily}
          want={(daily) => { rentWhole(false); want(daily); }}
          rentWhole={() => rentWhole(true)}
          buy={(item) => openBuy(item)}
          tryOut={tryOut}
          openMine={(id) => show("mine", id)}
        />
        </>
      ) : view === "pools" ? (
        <Groups
          data={pools.data}
          loading={pools.loading}
          error={pools.error}
          authed={authed}
          wanted={wanted}
          shop={catalog.data?.items ?? []}
          starting={starting}
          start={start}
          changed={changed}
          openMine={(id) => show("mine", id)}
          openSelling={() => show("selling")}
        />
      ) : view === "mine" ? (
        <>
          <Subscriptions
            items={mine.data?.items}
            summary={mine.data?.renewalSummary}
            loading={mine.loading}
            error={mine.error}
            policy={catalog.data?.policy}
            focus={focus || undefined}
            changed={changed}
            offers={catalog.data?.items ?? []}
            open={(id) => show("mine", id)}
            autoAdjust={!!focus && adjustTarget === focus}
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
        <Selling
          authed={authed}
          shop={catalog.data?.items ?? []}
          focus={params.get("focus") ?? undefined}
          changed={changed}
          startGroup={() => { start(true); show("pools"); }}
          legacy={seats.listed ? legacy(shareMarketHref({ workspace: "selling", seats: true }), w("你还有旧车位挂售。", "You still have seats listed.")) : null}
        />
      ) : (
        <>
          <Manage changed={changed} />
          {legacy("/share-market/?view=audit", w("旧车位的审计记录在原来的页面。", "The audit trail of seats is on the old page."))}
        </>
      )}
      {buying ? <Buy key={buying.id} item={buying} wanted={wanted} initialStart={buyStart} close={() => buy(undefined)} done={(id) => { buy(undefined); changed(); show("mine", id); }} /> : null}
      {trying && catalog.data ? <Trial item={trying} policy={catalog.data.policy} close={() => tryOut(undefined)} done={() => { tryOut(undefined); changed(); show("mine"); }} /> : null}
    </main>
  );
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
