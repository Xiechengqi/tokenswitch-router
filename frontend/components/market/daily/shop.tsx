"use client";
import { LimitLine, LimitWindows } from "./limits";
import { MaintenanceLine } from "@/components/market/maintenance";
import { UsageTrend } from "../usage-comparison";

import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ChevronRight } from "lucide-react";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Empty, field, heading } from "@/components/market/token/common";
import { AlertButton } from "@/components/market/alerts/alert-button";
import { MyAlerts } from "@/components/market/alerts/my-alerts";
import { useMarketAlerts } from "@/components/market/alerts/use-market-alerts";
import type { AlertCriteria } from "@/components/market/alerts/messages";
import { providerCategory, providerCategoryIdentity, providerCategoryKeyLabel, providerCategoryLabel } from "@/lib/provider-presentation";
import { cn } from "@/lib/utils";
import { Block, choice, chosen, Discount, discountText, FixedModel, label, other, Stepper, sub, Tag, Uptime, useClock, useNow, useWords, Who } from "./common";
import { BuyerAccess } from "./access";
import { shareReason } from "./messages";
import { offerShare } from "./share";
import { ShareButton } from "./share-button";
import { SellerHistory } from "./seller-record";
import { Slow, SpeedDetails, SpeedLine } from "./speed";
import { Estimate, PrivateRecord } from "./whole";
import {
  choices, cost, duration, family, familyKeyName, familyName, filterFamilies, HOUR, lowest, money, nearest, nextReset, parallel, parallelRange, refusal, searchTerms, selectedFamily, sorted, WHOLE, type Catalog, type Item, type Sort, type Words,
} from "./model";

const REMEMBERED = "tokenswitch_router_daily_provider_v1";
const PRESETS = [15, 30, 60, 120, 180];
const GRID =
  "grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-3 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)_minmax(13.5rem,1.4fr)_8rem_11rem]";

export function whyNot(item: Item, wanted: number, w: Words, at: (ms: number) => string) {
  const left = item.availableDailyUsd;
  switch (refusal(item, wanted)) {
    case null:
      return null;
    case "buyers_full":
      return item.whole ? w("已租出", "Rented") : w(`已满 ${item.maxBuyers} 个买家`, `It has its ${item.maxBuyers} buyers`);
    case "sold_out":
      return item.whole ? w("已租出", "Rented") : w("已售完", "Sold out");
    case "below_minimum":
      return w(`最低 $${item.minDailyUsd}/天 起`, `From $${item.minDailyUsd} a day`);
    case "not_enough":
      return w(`只剩 $${left}/天`, `Only $${left} a day left`);
    case "remainder":
      return w(`买完只剩 $${left - wanted}，别人买不了`, `It would leave $${left - wanted}, too little to sell`);
    default:
      return shareReason(item.blockedReason, w, item.outageResetMs ? at(item.outageResetMs) : undefined);
  }
}

export function Shop({
  data,
  loading,
  error,
  refresh,
  linkedOffer,
  wanted,
  whole,
  want,
  rentWhole,
  buy,
  tryOut,
  openMine,
  linkedFamily = "",
}: {
  data?: Catalog;
  loading: boolean;
  error?: string;
  refresh: () => void;
  linkedOffer?: string;
  wanted: number;
  whole: boolean;
  want: (daily: number) => void;
  rentWhole: () => void;
  buy: (item: Item) => void;
  tryOut: (item: Item) => void;
  openMine: (id: string) => void;
  /** A deep link's provider family; wins over the remembered choice. */
  linkedFamily?: string;
}) {
  const w = useWords();
  const { locale, t } = useLocaleText();
  const clock = useClock();
  const now = useNow(60_000);
  const alerts = useMarketAlerts("share", { onAvailable: refresh });
  const [picked, setPicked] = React.useState<{ value: string; pinned: boolean }>({ value: "", pinned: false });
  const [sort, setSort] = React.useState<Sort>("price");
  const [open, setOpen] = React.useState(linkedOffer ?? "");
  const target = React.useRef<HTMLLIElement>(null);
  React.useEffect(() => {
    if (linkedOffer) {
      setPicked({ value: "", pinned: true });
      setOpen(linkedOffer);
      const frame = requestAnimationFrame(() => target.current?.scrollIntoView({ block: "start" }));
      return () => cancelAnimationFrame(frame);
    }
    if (linkedFamily) {
      setPicked({ value: linkedFamily, pinned: true });
      return;
    }
    try {
      setPicked({ value: localStorage.getItem(REMEMBERED) ?? "", pinned: false });
    } catch {
      /* The choice is only a convenience. */
    }
  }, [linkedOffer, linkedFamily]);
  const choose = (next: string) => {
    setPicked({ value: next, pinned: true });
    try {
      localStorage.setItem(REMEMBERED, next);
    } catch {
      /* The choice is only a convenience. */
    }
  };

  // Two products with one price each to compare: never in the same list.
  const items = (data?.items ?? []).filter((item) => item.whole === whole);
  const groups = new Map<string, Item[]>();
  for (const item of items) groups.set(family(item), [...(groups.get(family(item)) ?? []), item]);
  const listedKeys = [...groups.keys()];
  const pinnedKeys = picked.pinned && picked.value ? [picked.value] : [];
  const filterKeys = filterFamilies(listedKeys, pinnedKeys);
  const selected = selectedFamily(picked, listedKeys);
  const shown = selected ? groups.get(selected) ?? [] : items;
  const fits = (item: Item) => refusal(item, wanted) === null;
  const buyable = sorted(shown.filter(fits), whole && sort === "left" ? "price" : sort);
  const rest = sorted(shown.filter((item) => !fits(item)), sort === "first" ? sort : "price");
  const low = buyable.length ? lowest(buyable) : 0;
  const cheaperUnsteady = buyable.some((item) => !item.steady && item.rateMilli < low);
  const reset = clock.time(nextReset(now));
  const minimum = data?.policy.minDailyUsd ?? 15;
  const stockSummary = cheaperUnsteady
    ? whole
      ? w(`${buyable.length} 个可租，稳定的最低`, `${buyable.length} to choose from, steady ones from`)
      : w(`${buyable.length} 个可买，稳定的最低`, `${buyable.length} to choose from, steady ones from`)
    : whole
      ? w(`${buyable.length} 个可租，最低`, `${buyable.length} to choose from, from`)
      : w(`${buyable.length} 个可买，最低`, `${buyable.length} to choose from, from`);
  const name = (key: string) => {
    const group = groups.get(key);
    if (group) {
      const identity = group[0].providerIdentity ?? undefined;
      return familyName(group[0], identity && providerCategoryLabel(providerCategory(identity), locale));
    }
    return familyKeyName(key, providerCategoryKeyLabel(key, locale));
  };
  // The chip icon of an empty family comes from the category catalog alone.
  const emptyIdentity = (key: string) =>
    providerCategoryKeyLabel(key, locale) ? providerCategoryIdentity(key as Parameters<typeof providerCategoryIdentity>[0], locale) : undefined;
  const usual = [w("轻度", "Light"), w("日常", "Daily"), w("重度", "Heavy"), w("团队", "Team")];
  // The alert watches the selected family exactly as the shop groups it:
  // the key is the family, whatever provider types it mixes.
  const criteria = (): AlertCriteria => {
    const out: AlertCriteria = whole ? { whole: true } : { whole: false, dailyUsd: wanted };
    if (selected) out.provider = selected;
    return out;
  };
  const remind = <AlertButton market="share" criteria={criteria()} alerts={alerts} />;

  return (
    <div className="grid min-w-0 gap-4">
      <section aria-label={w("选择每日额度", "Choose a daily quota")} className="z-10 grid min-w-0 items-center gap-x-8 gap-y-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm sm:px-5 md:grid-cols-[auto_minmax(0,1fr)_auto] xl:sticky xl:top-20">
        <div className="grid gap-2">
          <h2 className={label}>{w("每天需要多少额度？", "How much do you need a day?")}</h2>
          {whole ? (
            <p className="flex h-12 items-center text-2xl font-semibold text-slate-900">{w("整个 Share", "The whole Share")}</p>
          ) : (
            <Stepper id="daily-quota" name={w("每日额度，美元", "Daily quota in dollars")} value={wanted} min={minimum} onChange={want} />
          )}
        </div>
        <div className="grid min-w-0 gap-2">
          <div role="group" aria-label={w("常用额度", "Common amounts")} className="flex min-w-0 flex-wrap gap-1">
            {PRESETS.filter((daily) => daily >= minimum).map((daily, index) => (
              <button key={daily} type="button" aria-pressed={wanted === daily} className={cn(choice, wanted === daily ? chosen : other)} onClick={() => want(daily)}>
                ${daily}
                {usual[index] ? <span className="font-normal">{usual[index]}</span> : null}
              </button>
            ))}
            <button type="button" aria-pressed={whole} className={cn(choice, whole ? chosen : other)} onClick={rentWhole}>
              {w("整租", "Whole Share")}
              <span className="font-normal">{w("独享", "Just you")}</span>
            </button>
          </div>
          <p className={sub}>
            {whole
              ? w(
                  "一个账号只租给你一个人，不设每日额度，只受官方限额约束。租期 30 天。",
                  "The account behind it serves nobody but you. There is no daily quota, only the provider's own limits. Rented for 30 days.",
                )
              : w(
                  `按官方 API 价格折算的用量。每天 ${reset} 重置，没用完不结转。最多 ${parallel(wanted, data?.policy.maxParallel ?? 10)} 个请求同时进行。`,
                  `Usage at official API prices. Resets every day at ${reset}; nothing carries over. Up to ${parallel(wanted, data?.policy.maxParallel ?? 10)} requests at once.`,
                )}
          </p>
        </div>
        <div aria-live="polite" className="flex flex-wrap items-baseline gap-x-2 tabular-nums md:grid md:justify-items-end">
          {buyable.length ? (
            <>
              <span className={sub}>{stockSummary}</span>
              <b className="text-2xl font-semibold leading-8 text-slate-900">{money(cost(wanted, low))}</b>
              <span className={sub}>{buyable.some((item) => item.allowSevenDays) ? t("shareMarket.term.compare") : w("30 天价格", "30 days")}</span>
            </>
          ) : data ? (
            <span className={sub}>{whole ? w("暂时没有可租的", "Nothing to rent right now") : w("这个额度暂时没有", "Nothing at this amount")}</span>
          ) : null}
        </div>
      </section>

      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <div role="group" aria-label={w("供应商", "Provider")} className="-m-1 flex min-w-0 flex-1 basis-full items-center gap-1 overflow-x-auto p-1 sm:basis-auto">
          <button type="button" aria-pressed={!selected} className={cn(choice, selected ? other : chosen)} onClick={() => choose("")}>
            {w("全部", "All")} <span className="font-normal">{items.filter(fits).length}</span>
          </button>
          {filterKeys.map((key) => {
            const group = groups.get(key);
            const identity = group
              ? (group[0].providerIdentity ?? undefined) && providerCategoryIdentity(providerCategory(group[0].providerIdentity ?? undefined), locale)
              : emptyIdentity(key);
            return (
              <button key={key} type="button" aria-pressed={selected === key} className={cn(choice, selected === key ? chosen : other)} onClick={() => choose(key)}>
                <span aria-hidden className="inline-flex">
                  <ShareProviderLogo provider={{ providerIdentity: identity, providerName: name(key) }} size={14} />
                </span>
                {name(key)} <span className="font-normal">{(group ?? []).filter(fits).length}</span>
              </button>
            );
          })}
        </div>
        <select aria-label={w("排序", "Sort")} className={cn(field, "grow pr-8 text-xs sm:grow-0")} value={whole && sort === "left" ? "price" : sort} onChange={(event) => setSort(event.target.value as Sort)}>
          <option value="price">{w("价格从低到高", "Lowest price")}</option>
          <option value="uptime">{w("可用率从高到低", "Best uptime")}</option>
          <option value="first">{w("首字最快", "Fastest first token")}</option>
          {whole ? null : <option value="left">{w("剩余额度从多到少", "Most quota left")}</option>}
        </select>
        <MyAlerts market="share" alerts={alerts} names={{ providerName: name }} />
        <MarketRefreshButton busy={loading} onRefresh={refresh} />
      </div>

      {error ? <Alert status="danger">{error}</Alert> : null}
      {!data && loading ? (
        <p role="status" className="py-10 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p>
      ) : data && !items.length ? (
        <Empty>
          <div className="grid justify-items-center gap-3">
            <span>{whole ? w("还没有人整租。可以按每日额度买，或者等有人整租时提醒你。", "Nobody rents out a whole Share yet. Buy a daily quota instead, or get notified when one appears.") : w("还没有人挂售。", "Nothing is on sale yet.")}</span>
            {remind}
          </div>
        </Empty>
      ) : data && !buyable.length ? (
        <Empty>
          <div className="grid justify-items-center gap-3">
            {selected && !groups.get(selected)?.length ? (
              <span>{whole
                ? w(`现在没有人整租 ${name(selected)}。`, `Nobody rents out a whole ${name(selected)} Share right now.`)
                : w(`现在没有人挂售 ${name(selected)}。`, `Nobody is selling ${name(selected)} right now.`)}</span>
            ) : whole ? (
              <span>{w("现在都租出去了。", "All of them are rented right now.")}</span>
            ) : rest.length ? (
              <span>{w(`没有能提供 $${wanted}/天 的订阅。可以换个额度，或看看下面这些。`, `Nothing offers $${wanted} a day. Try another amount, or see below.`)}</span>
            ) : (
              <span>{w(`没有能提供 $${wanted}/天 的订阅。可以换个额度。`, `Nothing offers $${wanted} a day. Try another amount.`)}</span>
            )}
            {remind}
            {selected && !groups.get(selected)?.length ? (
              <Button size="sm" variant="outline" className="h-9" onPress={() => choose("")}>
                {w("看全部供应商", "See all providers")}
              </Button>
            ) : null}
          </div>
        </Empty>
      ) : null}

      {buyable.length ? (
        <div className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm">
          <div aria-hidden className={cn(GRID, "hidden border-b border-slate-200 bg-slate-50 px-5 py-2 text-xs text-slate-600 lg:grid")}>
            <span>{w("订阅", "Subscription")}</span>
            <span>{whole ? w("账号大约能用多少", "What the account can serve") : w("整块额度里你占多少", "Your part of the whole block")}</span>
            <span>{w("近 7 天可用", "Uptime, 7 days")}</span>
            <span className="text-right">{w("30 天价格", "30 days")}</span>
            <span />
          </div>
          <ul>
            {buyable.map((item) => (
              <li key={item.id} ref={item.id === linkedOffer ? target : undefined} className="scroll-mt-32 xl:scroll-mt-52 min-w-0 border-b border-slate-200 px-4 py-4 last:border-b-0 sm:px-5">
                <div className={GRID}>
                  <div className="contents min-w-0 lg:block">
                    <Who offered={item} tag={<>{item.webSearchPricePicos && <Tag tone="ok">{w("可联网搜索", "Web search")}</Tag>}{item.fixedModel ? <Tag tone="idle">{w("固定模型", "One model")}</Tag> : null}{item.steady ? null : <Tag tone="warn">{w("常中断", "Often down")}</Tag>}<PrivateRecord days={item.privateDays} /></>}>
                      <span className="flex min-w-0 items-center gap-2">
                        <span className="truncate">{item.shareName}</span>
                        <button
                          type="button"
                          aria-expanded={open === item.id}
                          aria-controls={"daily-" + item.id}
                          className="inline-flex shrink-0 items-center rounded font-medium text-accent hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                          onClick={() => setOpen(open === item.id ? "" : item.id)}
                        >
                          {w("详情", "Details")}
                          <ChevronRight aria-hidden className={cn("size-3 transition-transform motion-reduce:transition-none", open === item.id && "rotate-90")} />
                        </button>
                      </span>
                    </Who>
                    <SellerHistory compact record={item.sellerRecord} className="order-3 col-span-2 -mt-2 pl-12 lg:mt-0" />
                  </div>
                  <div className="order-3 col-span-2 grid min-w-0 gap-1 lg:order-none lg:col-span-1">
                    {whole ? (
                      <Estimate rate={item.rateMilli} capacity={item.capacity} />
                    ) : (
                      <>
                        <Block total={item.totalDailyUsd} sold={item.soldParts} mine={item.own || item.subscriptionId ? 0 : wanted} />
                        <p className={cn(sub, "flex flex-wrap justify-between gap-x-3 tabular-nums")}>
                          <span>
                            {item.own || item.subscriptionId ? null : <>{w("你买走 ", "You take ")}<b className="font-semibold text-slate-900">${wanted}</b></>}
                          </span>
                          <span>{w(`共 $${item.totalDailyUsd}/天，剩 $${item.availableDailyUsd}`, `$${item.availableDailyUsd} of $${item.totalDailyUsd} a day left`)}</span>
                        </p>
                      </>
                    )}
                  </div>
                  <div className="contents min-w-0 lg:block">
                    <div className="order-4 min-w-0">
                      <Uptime days={item.uptimeDays} average={item.uptimeMilli}>
                        {item.speed?.slow && <Slow />}
                      </Uptime>
                    </div>
                    <SpeedLine speed={item.speed} showModel={sort === "first"} shop />
                  </div>
                  <div className="order-2 grid justify-items-end gap-0.5 lg:order-none">
                    <b className="text-lg font-semibold tabular-nums text-slate-900">{money(cost(wanted, item.rateMilli))}</b>
                    {item.allowSevenDays && <span className={cn(sub, "tabular-nums")}>{t("shareMarket.term.price", { days: 7, amount: money(cost(wanted, item.rateMilli, 7)) })}</span>}
                    <span className="flex flex-wrap justify-end gap-1">
                      {item.steady && item.rateMilli === low && buyable.length > 1 ? <Tag tone="ok">{w("最低价", "Lowest")}</Tag> : null}
                      {whole ? null : <Discount rate={item.rateMilli} />}
                    </span>
                  </div>
                  <div className="order-5 flex items-center justify-end gap-2 lg:order-none">
                    {item.own ? (
                      <span className={sub}>{w("你的商品", "Yours")}</span>
                    ) : item.subscriptionId ? (
                      <Button size="sm" variant="outline" className="h-9" onPress={() => openMine(item.subscriptionId!)}>{w("已订阅", "Subscribed")}</Button>
                    ) : (
                      <>
                        {item.trial ? (
                          <Button size="sm" variant="ghost" className="h-9" onPress={() => tryOut(item)}>
                            {w("试用", "Try")} ${data!.policy.trialUsdMicros / 1_000_000}
                          </Button>
                        ) : null}
                        <Button size="sm" variant="primary" className="h-9 px-4" onPress={() => buy(item)}>{whole ? w("整租", "Rent") : w("购买", "Buy")}</Button>
                      </>
                    )}
                  </div>
                </div>
                <MaintenanceLine plan={item.maintenance} shop />
                <LimitLine source={item} />
                {open !== item.id && <UsageTrend value={item.usageComparison} showModel highOnly />}
                {open === item.id ? <More id={"daily-" + item.id} item={item} wanted={wanted} reset={reset} /> : null}
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {rest.length ? (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-rest">
          <h3 id="daily-rest" className={heading}>
            {whole ? w("租不了的", "Not available") : w(`$${wanted}/天 买不了的`, `Not at $${wanted} a day`)}
            <span className="ml-1.5 tabular-nums text-slate-400">{rest.length}</span>
          </h3>
          <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
            {rest.map((item) => {
              const byAmount = ["below_minimum", "not_enough", "remainder"].includes(refusal(item, wanted) ?? "");
              const near = byAmount && !whole ? nearest(choices(item), wanted) : undefined;
              return (
                <li key={item.id} ref={item.id === linkedOffer ? target : undefined} className="scroll-mt-32 xl:scroll-mt-52 flex min-w-0 flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-4 py-3 last:border-b-0 sm:px-5">
                  <Who offered={item} tag={<>{item.webSearchPricePicos && <Tag tone="ok">{w("可联网搜索", "Web search")}</Tag>}{item.fixedModel && <Tag tone="idle">{w("固定模型", "One model")}</Tag>}</>}>
                    {item.shareName} · {whole ? w(`${money(cost(WHOLE, item.rateMilli))}/30 天`, `${money(cost(WHOLE, item.rateMilli))} for 30 days`) : discountText(item.rateMilli, w)}
                    {!item.access || item.subscriptionId ? <> · {whyNot(item, wanted, w, clock.at)}</> : null}
                    <SpeedLine speed={item.speed} showModel={sort === "first"} />
                    <MaintenanceLine plan={item.maintenance} shop />
                    {item.blockedReason !== "quota_blocked" && <LimitLine source={item} />}
                    <SellerHistory compact record={item.sellerRecord} />
                  </Who>
                  {item.own ? (
                    <span className={sub}>{w("你的商品", "Yours")}</span>
                  ) : item.subscriptionId ? (
                    <Button size="sm" variant="outline" className="h-9" onPress={() => openMine(item.subscriptionId!)}>{w("已订阅", "Subscribed")}</Button>
                  ) : item.access ? (
                    <BuyerAccess access={item.access} targetKind="share_daily_offer" targetId={item.id} refresh={refresh} />
                  ) : near ? (
                    <Button size="sm" variant="outline" className="h-9 tabular-nums" onPress={() => want(near)}>
                      {w(`改为 $${near}/天，${money(cost(near, item.rateMilli))}`, `Make it $${near} a day, ${money(cost(near, item.rateMilli))}`)}
                    </Button>
                  ) : null}
                  <UsageTrend value={item.usageComparison} showModel highOnly />
                </li>
              );
            })}
          </ul>
        </section>
      ) : null}
    </div>
  );
}

function More({ id, item, wanted, reset }: { id: string; item: Item; wanted: number; reset: string }) {
  const w = useWords();
  const { t } = useLocaleText();
  const down = item.uptimeMilli === null ? 0 : ((1000 - item.uptimeMilli) / 1000) * 7 * 24 * HOUR;
  const parts: [string, React.ReactNode][] = [
    [w("工具", "Tools"), searchTerms(item.webSearchPricePicos, item.whole, w)],
    [w("可用模型", "Models"), <>{item.models.length ? item.models.join(w("、", ", ")) : w("跟随上游，买后可查", "Whatever the upstream account offers")}<FixedModel model={item.fixedModel} /></>],
    [
      w("你能得到", "What you get"),
      item.whole
        ? w(
            `整个账号 30 天，${item.maxParallel === null ? "同时请求数不限" : `最多 ${item.maxParallel} 个请求同时进行`}。车主每天最多自查 $5，用了多少你看得到。`,
            `The whole account for 30 days, ${item.maxParallel === null ? "any number of requests at once" : `up to ${item.maxParallel} requests at once`}. The seller may check it with up to $5 a day, and you see how much.`,
          )
        : <>
            {w(`每天 $${wanted} 额度，每天 ${reset} 重置。`, `$${wanted} of usage a day, reset at ${reset}. `)}
            {t("shareMarket.queue.atOnce", parallelRange(item, wanted))}
          </>,
    ],
    [
      w("近 7 天", "Last 7 days"),
      item.uptimeMilli === null
        ? w("刚上架，还没有记录。", "Just listed; nothing recorded yet.")
        : down < HOUR
          ? w("基本没有中断。", "Hardly any downtime.")
          : w(`累计约 ${duration(Math.round(down / HOUR) * HOUR, w)}用不了。`, `Down for about ${duration(Math.round(down / HOUR) * HOUR, w)} in all. `) + (item.whole ? w("中断多久退多久的钱。", "The price of that time is refunded.") : w("中断当天没用完的额度，按时长比例退款。", "Unused quota of such days is refunded in proportion.")),
    ],
  ];
  return (
    <div id={id} className="mt-4 grid min-w-0 grid-cols-1 gap-3 rounded-lg bg-slate-50 p-4 text-sm leading-6 text-slate-700">
      <UsageTrend value={item.usageComparison} showModel />
      <SpeedDetails speed={item.speed} />
      <LimitWindows windows={item.officialLimits?.windows} />
      <SellerHistory record={item.sellerRecord} />
      {!item.own && <SellerRequestNotice />}
      <dl className="grid min-w-0 gap-4 md:grid-cols-3">
        {parts.map(([title, text]) => (
          <div key={title} className="min-w-0">
            <dt className="text-xs font-semibold text-slate-900">{title}</dt>
            <dd className="[overflow-wrap:anywhere]">{text}</dd>
          </div>
        ))}
      </dl>
      <div className="flex flex-wrap justify-end gap-2">
        <ShareButton {...offerShare(item, wanted, w)} />
      </div>
    </div>
  );
}
