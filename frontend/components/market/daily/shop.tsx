"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { ChevronRight, Info } from "lucide-react";
import { AgentClientLogo } from "@/components/common/agent-client-logo";
import { InfoHint } from "@/components/common/info-hint";
import { VerificationBadge } from "@/components/common/market-verification";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useBarHeight } from "@/components/layout/app-bars";
import { AlertButton } from "@/components/market/alerts/alert-button";
import { MyAlerts } from "@/components/market/alerts/my-alerts";
import { useMarketAlerts } from "@/components/market/alerts/use-market-alerts";
import { MaintenanceLine, maintenanceText } from "@/components/market/maintenance";
import { Empty, field, heading } from "@/components/market/token/common";
import { providerCategory, providerCategoryIdentity, providerCategoryKeyLabel, providerCategoryLabel } from "@/lib/provider-presentation";
import { cn } from "@/lib/utils";
import { actualText } from "../actual-price";
import { BurnNote, burnNoteText, UsageTrend } from "../usage-comparison";
import { LimitLine, LimitWindows } from "./limits";
import { Block, DailyBuyer, WorkTime, choice, chosen, discountText, FixedModel, InterruptionTag, label, other, Stepper, sub, Tag, Uptime, useClock, useNow, useWords } from "./common";
import { dayAdvice } from "./guidance";
import { BuyerAccess } from "./access";
import { EmptyShop } from "./empty-shop";
import { SellerNamed, SellerNotice } from "./custom-source";
import { accessMessage, limitWarning, shareReason, weekUptime } from "./messages";
import { offerShare } from "./share";
import { ShareButton } from "./share-button";
import { answeredWarning, compactSpeed, isEmptyShop, mobileStats, shareAlertCriteria, shopReminder } from "./shop-summary";
import { SellerHistory } from "./seller-record";
import { Slow, SpeedDetails, SpeedLine } from "./speed";
import { toolName, toolsFor, toolShelf, worksIn } from "./tools";
import { ToolDetail, ToolPicker } from "./tools-view";
import { Estimate, PrivateRecord } from "./whole";
import {
  actualRate, cheapest, choices, cost, family, familyKeyName, familyName, filterFamilies, forcedRefundCount, forcedRefundText, money, nearest, nextReset, parallel, parallelRange, planName, refusal, searchTerms, selectedFamily, sorted, type Catalog, type Item, type Sort, type Words,
} from "./model";

const REMEMBERED = "tokenswitch_router_daily_provider_v1";
const PRESETS = [15, 30, 60, 120, 180];
const GRID = "grid min-w-0 items-center gap-y-1 lg:grid-cols-[minmax(0,1.8fr)_minmax(0,1.15fr)_minmax(0,1fr)_minmax(0,1fr)_9.5rem] lg:gap-x-3 lg:gap-y-0 xl:gap-x-4";
const ROW = "app-scroll-target min-w-0 border-b border-slate-200 px-2.5 py-2.5 last:border-b-0 sm:px-5 lg:py-1";
const ACTION = "h-9 shrink-0 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

function OfferName({ item, showVerification }: { item: Item; showVerification?: boolean }) {
  const name = planName(item, useWords());
  return (
    <div className="flex min-w-0 items-center gap-2 lg:col-start-1 lg:row-start-1">
      <span aria-hidden className="grid size-7 shrink-0 place-items-center rounded-lg border border-slate-200 bg-white">
        <ShareProviderLogo provider={{ providerIdentity: item.providerIdentity ?? undefined, providerName: item.providerType }} size={18} />
      </span>
      <strong title={name} className="min-w-0 text-sm font-semibold text-slate-900 max-lg:line-clamp-2 max-lg:wrap-anywhere lg:truncate">{name}</strong>
      {showVerification && item.source?.verification && <span className="hidden shrink-0 lg:inline-flex"><VerificationBadge value={item.source.verification} /></span>}
    </div>
  );
}

function ToolIcons({ item, narrow }: { item: Item; narrow: boolean }) {
  const w = useWords();
  const tools = toolsFor(item).filter((one) => one.fits);
  if (!tools.length) return null;
  return (
    <span className={cn("mr-1.5 inline-flex shrink-0 items-center gap-0.5 whitespace-nowrap", narrow && "max-xl:hidden")}>
      <span className="sr-only">{w("能用在", "Works in")}</span>
      {tools.slice(0, 3).map(({ key, name }) => (
        <span key={key} role="img" aria-label={name} title={name}><AgentClientLogo client={key} /></span>
      ))}
      {tools.length > 3 && <span className="ml-0.5">{w(`等 ${tools.length} 种`, `${tools.length} total`)}</span>}
    </span>
  );
}

function Reminder({ text, more }: NonNullable<ReturnType<typeof shopReminder>>) {
  const w = useWords();
  return (
    <span className="inline-flex min-w-0 items-center gap-1 text-amber-800 max-lg:order-first">
      <span className="truncate" title={text}>{text}</span>
      {more > 0 && <>
        <span aria-hidden className="shrink-0 tabular-nums">+{more}</span>
        <span className="sr-only">{w(`还有 ${more} 条提醒，在详情里`, `${more} more ${more === 1 ? "warning" : "warnings"} in details`)}</span>
      </>}
    </span>
  );
}

function Quota({ item, wanted, compact }: { item: Item; wanted: number; compact?: boolean }) {
  const w = useWords();
  if (item.whole) return <div className={compact ? "truncate" : undefined}><Estimate rate={item.rateMilli} capacity={item.capacity} /></div>;
  const mine = item.own || item.subscriptionId ? 0 : wanted;
  const left = w(`共 $${item.totalDailyUsd}/天，剩 $${item.availableDailyUsd}`, `$${item.availableDailyUsd} of $${item.totalDailyUsd}/day left`);
  return (
    <div className="grid min-w-0 gap-1">
      <Block total={item.totalDailyUsd} sold={item.soldParts} mine={mine} />
      <p className={cn(sub, "flex justify-between gap-x-1 tabular-nums", !compact && "flex-wrap")}>
        {mine > 0 && <span className="shrink-0">{w("你买走 ", "You take ")}<b className="font-semibold text-slate-900">${mine}</b></span>}
        <span className={compact ? "truncate" : undefined} title={left}>{left}</span>
      </p>
    </div>
  );
}

export function whyNot(item: Item, wanted: number, w: Words, at: (ms: number) => string) {
  const left = item.availableDailyUsd;
  switch (refusal(item, wanted)) {
    case null:
      return null;
    case "buyers_full":
      return item.whole ? w("已租出", "Rented") : w(`已满 ${item.maxBuyers} 个买家`, `It has its ${item.maxBuyers} buyers`);
    case "sold_out":
      if (item.whole) return w("已租出", "Rented");
      return left > 0
        ? w(`只剩 $${left}/天，不够最低 $${item.minDailyUsd}/天`, `Only $${left} a day left, below the $${item.minDailyUsd} minimum`)
        : w("已售完", "Sold out");
    case "below_minimum":
      return w(`最低 $${item.minDailyUsd}/天 起`, `From $${item.minDailyUsd} a day`);
    case "not_enough":
      return w(`只剩 $${left}/天`, `Only $${left} a day left`);
    case "remainder":
      return w(`买完只剩 $${left - wanted}，别人买不了`, `It would leave $${left - wanted}, too little to sell`);
    default:
      return shareReason(item.blockedReason, w, item.outageResetMs ? at(item.outageResetMs) : undefined, item.creditsUsedUp);
  }
}

export function Shop({
  data,
  loading,
  error,
  refresh,
  recruiting,
  openPools,
  linkedOffer,
  wanted,
  whole,
  want,
  rentWhole,
  buy,
  tryOut,
  openMine,
  linkedFamily = "",
  tool,
  pickTool,
  keepLinked,
}: {
  data?: Catalog;
  loading: boolean;
  error?: string;
  refresh: () => void;
  recruiting: number;
  openPools: () => void;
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
  /** The buyer's own tool, or "" for all of them. */
  tool: string;
  pickTool: (tool: string) => void;
  /** An offer somebody was sent shows even if it does not work in `tool`. */
  keepLinked: boolean;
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
  const quotaBar = useBarHeight("--page-header-h");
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
  for (const item of items) if (worksIn(item, tool)) groups.set(family(item), [...(groups.get(family(item)) ?? []), item]);
  const listedKeys = [...groups.keys()];
  const pinnedKeys = picked.pinned && picked.value ? [picked.value] : [];
  const filterKeys = filterFamilies(listedKeys, pinnedKeys);
  const selected = selectedFamily(picked, listedKeys);
  const inFamily = selected ? items.filter((item) => family(item) === selected) : items;
  const { usable: shown, guest, hidden } = toolShelf(inFamily, tool, keepLinked ? linkedOffer : undefined);
  const fits = (item: Item) => refusal(item, wanted) === null;
  const buyable = sorted(shown.filter(fits), whole && sort === "left" ? "price" : sort);
  const rest = sorted(shown.filter((item) => !fits(item)), sort === "first" ? sort : "price");
  // The numbers above the list never count the guest.
  const listed = guest && fits(guest) ? [guest, ...buyable] : buyable;
  const unavailable = guest && !fits(guest) ? [guest, ...rest] : rest;
  const mine = toolName(tool);
  const best = cheapest(buyable);
  const low = best[0]?.rateMilli ?? 0;
  const lowest = (item: Item) => item.steady && best.includes(item) && buyable.length > 1;
  const cheaperUnsteady = !!best[0]?.steady && buyable.some((item) => !item.steady && actualRate(item) < actualRate(best[0]));
  const reset = clock.time(nextReset(now));
  const minimum = data?.policy.minDailyUsd ?? 15;
  const stockSummary = cheaperUnsteady
    ? whole
      ? w(`${buyable.length} 个可租，稳定的最低`, `${buyable.length} to choose from, steady ones from`)
      : w(`${buyable.length} 个可买，稳定的最低`, `${buyable.length} to choose from, steady ones from`)
    : whole
      ? w(`${buyable.length} 个可租，最低`, `${buyable.length} to choose from, from`)
      : w(`${buyable.length} 个可买，最低`, `${buyable.length} to choose from, from`);
  const stockShort = whole
    ? w(`${buyable.length} 件可租`, `${buyable.length} to rent`)
    : w(`${buyable.length} 件可买`, `${buyable.length} available`);
  const compare = buyable.some((item) => item.allowSevenDays) ? t("shareMarket.term.compare") : w("30 天价格", "30 days");
  const atOnce = parallel(wanted, data?.policy.maxParallel ?? 10);
  const quotaNote = whole
    ? w(
        "一个账号只租给你一个人，不设每日额度，只受官方限额约束。租期 30 天。",
        "The account behind it serves nobody but you. There is no daily quota, only the provider's own limits. Rented for 30 days.",
      )
    : w(
        `按官方 API 价格折算的用量。每天 ${reset} 重置，没用完不结转。最多 ${atOnce} 个请求同时进行。`,
        `Usage at official API prices. Resets every day at ${reset}; nothing carries over. Up to ${atOnce} requests at once.`,
      );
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
  const { text, suggested, warning } = dayAdvice(React.useContext(DailyBuyer).usual, wanted, w, shown, minimum);
  const empty = isEmptyShop({ data, error });
  const presets = PRESETS.filter((daily) => daily >= minimum);
  const criteria = shareAlertCriteria(empty ? Math.max(wanted, minimum) : wanted, whole, selected);
  const remind = <AlertButton market="share" criteria={criteria} alerts={alerts} />;
  const actions = <>
    <MyAlerts compact market="share" alerts={alerts} names={{ providerName: name }} />
    <MarketRefreshButton busy={loading} onRefresh={refresh} />
  </>;
  React.useEffect(() => {
    if (empty && !whole && wanted < minimum) want(minimum);
  }, [empty, whole, wanted, minimum, want]);
  if (empty) return (
    <EmptyShop
      {...{ criteria, name, actions, remind, recruiting, openPools }}
      families={filterKeys.map((key) => ({ key, identity: emptyIdentity(key) }))}
      amounts={presets.length ? presets : [minimum]}
      change={(provider, daily) => {
        choose(provider);
        if (daily === undefined) rentWhole();
        else want(daily);
      }}
    />
  );
  const accountAction = (item: Item) => item.own ? (
    <span className={cn(sub, "lg:justify-self-end")}>{w("你的商品", "Yours")}</span>
  ) : item.subscriptionId ? (
    <Button size="sm" variant="outline" className={ACTION} onPress={() => openMine(item.subscriptionId!)}>{w("已订阅", "Subscribed")}</Button>
  ) : null;
  const details = (item: Item) => (
    <button type="button" aria-expanded={open === item.id} aria-controls={"daily-" + item.id}
      className={cn(ACTION, "inline-flex items-center rounded text-xs font-medium text-accent hover:underline focus-visible:outline-none")}
      onClick={() => setOpen(open === item.id ? "" : item.id)}>
      {w("详情", "Details")}
      <ChevronRight aria-hidden className={cn("size-3 transition-transform motion-reduce:transition-none", open === item.id && "rotate-90")} />
    </button>
  );

  const more = (item: Item, reason?: string | null) => open === item.id && (
    <More item={item} wanted={wanted} reset={reset} lowest={lowest(item)} tool={tool} reason={reason}
      trialUsd={reason == null && item.trial ? data!.policy.trialUsdMicros / 1_000_000 : undefined} />
  );
  const reminderFor = (item: Item) => shopReminder(item, w, {
    incompatibleTool: item === guest ? mine : undefined,
    burn: burnNoteText({ item, dailyUsd: wanted }, t),
    limit: item.blockedReason === "quota_blocked" ? undefined : limitWarning(item.officialLimits, w, clock, undefined, item.outageResetMs),
    maintenance: maintenanceText(item.maintenance, true, now, clock, t),
  });

  return (
    <div className="grid min-w-0 gap-4">
      <section ref={quotaBar} aria-label={w("选择每日额度", "Choose a daily quota")} className="z-10 grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-center gap-y-1 rounded-xl border border-slate-200 bg-white px-2.5 py-2 shadow-sm sm:px-5 lg:grid-cols-[auto_minmax(0,1fr)_auto] lg:gap-x-8 lg:gap-y-4 lg:py-4 xl:sticky xl:top-[var(--app-header-h,0px)]">
        <h2 className="order-first flex items-center text-xs font-semibold text-slate-900 lg:hidden">
          {w("每天需要多少额度？", "Daily quota")}
          <InfoHint label={w("怎么算的", "How it works")} trigger={<span className="grid size-9 place-items-center text-slate-600"><Info aria-hidden className="size-4" /></span>}>
            <span className="grid gap-1 text-left font-normal">
              <span>{quotaNote}</span>
              {buyable.length > 0 && <span>{compare}</span>}
              {!whole && text && <span>{text}</span>}
            </span>
          </InfoHint>
        </h2>
        <div className="-m-px col-span-full flex min-w-0 items-center gap-2 overflow-x-auto p-px lg:contents">
          <div className="grid shrink-0 gap-2">
            <h2 className={cn(label, "hidden lg:block")}>{w("每天需要多少额度？", "How much do you need a day?")}</h2>
            {whole ? (
              <p className="flex h-9 items-center text-base font-semibold text-slate-900 lg:h-12 lg:text-2xl">{w("整个 Share", "The whole Share")}</p>
            ) : (
              <Stepper size="shop" id="daily-quota" name={w("每日额度，美元", "Daily quota in dollars")} value={wanted} min={minimum} onChange={want} />
            )}
          </div>
          <div className="contents lg:grid lg:min-w-0 lg:gap-2">
            <div role="group" aria-label={w("常用额度", "Common amounts")} className="flex shrink-0 gap-2 lg:min-w-0 lg:flex-wrap lg:gap-1">
              {presets.map((daily) => (
                <button key={daily} type="button" aria-pressed={wanted === daily} className={cn(choice, wanted === daily ? chosen : other)} onClick={() => want(daily)}>
                  ${daily}
                </button>
              ))}
              <button type="button" aria-pressed={whole} className={cn(choice, whole ? chosen : other)} onClick={rentWhole}>
                {w("整租", "Whole Share")}
                <span className="font-normal">{w("独享", "Just you")}</span>
              </button>
            </div>
            <p className={cn(sub, "hidden lg:block")}>{quotaNote}</p>
          </div>
        </div>
        <div aria-live="polite" className="order-first flex min-w-0 flex-wrap items-baseline justify-end gap-x-1 text-right tabular-nums lg:order-none lg:grid lg:justify-items-end lg:gap-x-2">
          {buyable.length ? (
            <>
              <span className={cn(sub, "lg:hidden")}>{stockShort}{cheaperUnsteady ? w("，稳定的最低", ", steady from") : w("，最低", ", from")}</span>
              <span className={cn(sub, "hidden lg:inline")}>{stockSummary}</span>
              <b className="text-sm font-semibold text-slate-900 lg:text-2xl lg:leading-8">{money(cost(wanted, low))}</b>
              <span className={cn(sub, "hidden lg:inline")}>{compare}</span>
            </>
          ) : data ? (
            <span className={sub}>{whole ? w("暂时没有可租的", "Nothing to rent right now") : w("这个额度暂时没有", "Nothing at this amount")}</span>
          ) : null}
        </div>
        <p className="col-span-full text-xs leading-5 text-slate-600 lg:hidden">
          {whole
            ? w("独享 30 天，无每日额度，只受官方限额约束。", "Just you for 30 days. Only provider limits apply.")
            : w(`每天 ${reset} 重置，用不完不结转，最多 ${atOnce} 个同时用`, `Resets ${reset} daily, no rollover, up to ${atOnce} at once`)}
        </p>
        {!whole && (
          <div className={cn(sub, "col-span-full flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 tabular-nums lg:grid")} aria-live="polite">
            <WorkTime items={buyable} daily={wanted} />
            <div className="contents lg:flex lg:min-h-9 lg:min-w-0 lg:flex-wrap lg:items-center lg:gap-x-2 lg:gap-y-1">
              {text && <span className="hidden lg:inline">{text}</span>}
              {suggested !== undefined && (
                <Button size="sm" variant="outline" className={ACTION} onPress={() => want(suggested)}>
                  <span className="lg:hidden">{w(`建议选 $${suggested}`, `Try $${suggested}`)}</span>
                  <span className="hidden lg:inline">{w(`选 $${suggested}`, `Use $${suggested}`)}</span>
                </Button>
              )}
              {warning && <span className="text-amber-800">{warning}</span>}
            </div>
          </div>
        )}
      </section>

      <div className="flex min-w-0 flex-col gap-2 lg:flex-row lg:flex-wrap lg:items-center">
        <div role="group" aria-label={w("供应商", "Provider")} className="-m-1 flex min-w-0 items-center gap-2 overflow-x-auto p-1 lg:flex-1 lg:gap-1">
          <button type="button" aria-pressed={!selected} className={cn(choice, selected ? other : chosen)} onClick={() => choose("")}>
            {w("全部", "All")} <span className="font-normal">{items.filter((item) => worksIn(item, tool) && fits(item)).length}</span>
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
        <div className="flex min-w-0 items-center gap-2 lg:contents">
          <ToolPicker value={tool} change={pickTool} count={(key) => inFamily.filter((item) => worksIn(item, key) && fits(item)).length} />
          <select aria-label={w("排序", "Sort")} className={cn(field, "flex-1 pl-1.5 pr-3 text-xs lg:flex-none lg:pl-2.5 lg:pr-8")} value={whole && sort === "left" ? "price" : sort} onChange={(event) => setSort(event.target.value as Sort)}>
            <option value="price">{w("价格从低到高", "Lowest price")}</option>
            <option value="uptime">{w("可用率从高到低", "Best uptime")}</option>
            <option value="first">{w("首字最快", "Fastest first token")}</option>
            {whole ? null : <option value="left">{w("剩余额度从多到少", "Most quota left")}</option>}
          </select>
          {actions}
        </div>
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
            {tool && hidden + (guest ? 1 : 0) > 0 && !shown.length ? (
              <span>{selected
                ? whole
                  ? w(`没有能用在 ${mine} 里的 ${name(selected)} 整租。`, `No whole ${name(selected)} Share works in ${mine}.`)
                  : w(`没有能用在 ${mine} 里的 ${name(selected)} Share。`, `No ${name(selected)} Share works in ${mine}.`)
                : whole
                  ? w(`没有能用在 ${mine} 里的整租。`, `No whole Share for rent works in ${mine}.`)
                  : w(`没有能用在 ${mine} 里的 Share。`, `No Share works in ${mine}.`)}</span>
            ) : selected && !groups.get(selected)?.length ? (
              <span>{whole
                ? w(`现在没有人整租 ${name(selected)}。`, `Nobody rents out a whole ${name(selected)} Share right now.`)
                : w(`现在没有人挂售 ${name(selected)}。`, `Nobody is selling ${name(selected)} right now.`)}</span>
            ) : whole ? (
              <span>{tool ? w(`能用在 ${mine} 里的都租出去了。`, `All that work in ${mine} are rented right now.`) : w("现在都租出去了。", "All of them are rented right now.")}</span>
            ) : tool ? (
              <span>{w(`$${wanted}/天 没有能用在 ${mine} 里的 Share。可以换个额度，或看看下面这些。`, `No Share that works in ${mine} offers $${wanted} a day. Try another amount, or see below.`)}</span>
            ) : rest.length ? (
              <span>{w(`没有能提供 $${wanted}/天 的订阅。可以换个额度，或看看下面这些。`, `Nothing offers $${wanted} a day. Try another amount, or see below.`)}</span>
            ) : (
              <span>{w(`没有能提供 $${wanted}/天 的订阅。可以换个额度。`, `Nothing offers $${wanted} a day. Try another amount.`)}</span>
            )}
            {remind}
            {tool && hidden + (guest ? 1 : 0) > 0 ? (
              <Button size="sm" variant="outline" className="h-9" onPress={() => pickTool("")}>
                {w("看全部工具", "See all tools")}
              </Button>
            ) : null}
            {selected && !groups.get(selected)?.length ? (
              <Button size="sm" variant="outline" className="h-9" onPress={() => choose("")}>
                {w("看全部供应商", "See all providers")}
              </Button>
            ) : null}
          </div>
        </Empty>
      ) : null}

      {listed.length ? (
        <div className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-sm">
          <div aria-hidden className={cn(GRID, "hidden border-b border-slate-200 bg-slate-50 px-5 py-2 text-xs text-slate-600 lg:grid")}>
            <span>{w("订阅", "Subscription")}</span>
            <span>{whole ? w("账号大约能用多少", "What the account can serve") : w("整块额度里你占多少", "Your part of the whole block")}</span>
            <span>{w("近 7 天可用", "Uptime, 7 days")}</span>
            <span className="text-right">{w("30 天价格", "30 days")}</span>
            <span />
          </div>
          <ul>
            {listed.map((item) => {
              const reminder = reminderFor(item);
              const speed = compactSpeed(item.speed, w, t);
              const discount = !whole && (actualText(item.rateMilli * 1000, item.burnMilli, w) || discountText(item.rateMilli, w));
              return (
                <li key={item.id} ref={item.id === linkedOffer ? target : undefined} className={ROW}>
                  <div className={GRID}>
                    <div className="flex min-w-0 items-center justify-between gap-2 lg:contents">
                      <OfferName item={item} showVerification />
                      <span className="flex min-w-0 shrink-0 items-baseline justify-end gap-1 tabular-nums lg:col-start-4 lg:row-start-1">
                        <span className={cn(sub, "lg:sr-only")}>{w("30 天", "30 days")}</span>
                        {lowest(item) && <span className="hidden truncate text-xs font-medium text-emerald-800 lg:inline lg:max-xl:text-[11px]">{w("最低价", "Lowest")}</span>}
                        <b className="text-lg font-semibold text-slate-900">{money(cost(wanted, item.rateMilli))}</b>
                      </span>
                    </div>
                    <div className="flex min-w-0 items-center justify-between gap-1.5 text-[11px] leading-5 tabular-nums text-slate-600 sm:text-xs lg:contents">
                      <span className="truncate lg:hidden">{mobileStats(item, w, t)}</span>
                      <span className="flex min-w-0 shrink-0 items-center justify-end gap-1 max-lg:max-w-[45%] lg:col-start-4 lg:row-start-2 lg:max-xl:text-[11px]">
                        {item.allowSevenDays && <span className="shrink-0">{t("shareMarket.term.price", { days: 7, amount: money(cost(wanted, item.rateMilli, 7)) })}</span>}
                        {discount && <span className={cn("truncate font-medium", item.burnMilli != null ? "text-amber-800" : "text-sky-800")}>{discount}</span>}
                      </span>
                    </div>
                    <div className="hidden min-w-0 lg:col-start-2 lg:row-span-2 lg:row-start-1 lg:block">
                      <Quota item={item} wanted={wanted} compact />
                    </div>
                    <div className="hidden min-w-0 gap-1 lg:col-start-3 lg:row-span-2 lg:row-start-1 lg:grid">
                      <Uptime days={item.uptimeDays} average={item.uptimeMilli} watchedMs={item.watchedMs} inline />
                      {speed && <span className={cn(sub, "truncate tabular-nums xl:hidden")}>{speed}</span>}
                      <div className={speed ? "hidden xl:contents" : "contents"}>
                        <SpeedLine speed={item.speed} showModel={sort === "first"} shop />
                      </div>
                    </div>
                    <div className="flex min-w-0 items-center justify-between gap-2 lg:contents">
                      <div className={cn(sub, "flex min-w-0 items-center lg:@container lg:col-start-1 lg:row-start-2")}>
                        {/* The name yields first. If the icons cannot fit as a group, hide the wrapped line. */}
                        <span className="flex max-h-5 min-w-0 flex-wrap items-center overflow-hidden">
                          <span className="hidden h-5 min-w-0 max-w-max flex-1 sm:block">
                            {item.shareName && <span className={cn("mr-1.5 block truncate", reminder && "max-w-[25cqi]")} title={item.shareName}>{item.shareName}</span>}
                          </span>
                          {!tool && <ToolIcons item={item} narrow={!!reminder} />}
                        </span>
                        <span className="flex min-w-0 max-w-full shrink-0 items-center gap-1.5">
                          {details(item)}
                          {reminder && <Reminder {...reminder} />}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center justify-end gap-2 lg:col-start-5 lg:row-span-2 lg:row-start-1">
                        {accountAction(item) ?? (
                          <>
                            {item.trial && (
                              <Button size="sm" variant="ghost" className={cn(ACTION, "px-2")} isDisabled={data?.rentalsPaused} onPress={() => tryOut(item)}>
                                {w("试用", "Try")} ${data!.policy.trialUsdMicros / 1_000_000}
                              </Button>
                            )}
                            <Button size="sm" variant="primary" className={cn(ACTION, "px-4")} isDisabled={data?.rentalsPaused} onPress={() => buy(item)}>{whole ? w("整租", "Rent") : w("购买", "Buy")}</Button>
                          </>
                        )}
                      </div>
                    </div>
                  </div>
                  {more(item)}
                </li>
              );
            })}
          </ul>
        </div>
      ) : null}

      {unavailable.length ? (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-rest">
          <h3 id="daily-rest" className={heading}>
            {whole ? w("租不了的", "Not available") : w(`$${wanted}/天 买不了的`, `Not at $${wanted} a day`)}
            <span className="ml-1.5 tabular-nums text-slate-400">{unavailable.length}</span>
          </h3>
          <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
            {unavailable.map((item) => {
              const byAmount = ["below_minimum", "not_enough", "remainder"].includes(refusal(item, wanted) ?? "");
              const near = byAmount && !whole ? nearest(choices(item), wanted) : undefined;
              const access = !item.own && !item.subscriptionId && item.access;
              const request = access && accessMessage(access, t);
              const reason = request ? request.text : whyNot(item, wanted, w, clock.at);
              const reminder = item === guest || item.answered ? reminderFor(item) : null;
              const hasButton = item.subscriptionId || (!item.own && (request ? request.button : near));
              return (
                <li key={item.id} ref={item.id === linkedOffer ? target : undefined} className={ROW}>
                  <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.5fr)_14rem] lg:py-1 lg:[&_button]:justify-self-end">
                    <div className="col-span-full flex min-w-0 items-center gap-2 lg:col-span-1">
                      <OfferName item={item} />
                      {details(item)}
                    </div>
                    <div className={cn(sub, "flex min-w-0 items-center gap-x-1.5 leading-4", reminder && hasButton && "max-lg:flex-wrap")}>
                      <span title={reason ?? undefined} className={cn("line-clamp-2 min-w-0", reminder && "max-lg:line-clamp-1", item.creditsUsedUp && "text-amber-800")}>{reason}</span>
                      {reminder && <span className="flex min-w-0 max-w-full shrink-0"><Reminder {...reminder} /></span>}
                    </div>
                    {accountAction(item) ?? (access ? (
                      <BuyerAccess actionOnly access={access} targetKind="share_daily_offer" targetId={item.id} refresh={refresh} />
                    ) : near ? (
                      <Button size="sm" variant="outline" className={cn(ACTION, "tabular-nums max-lg:px-2 max-lg:text-xs")} onPress={() => want(near)}>
                        {w(`改为 $${near}/天，${money(cost(near, item.rateMilli))}`, `Make it $${near} a day, ${money(cost(near, item.rateMilli))}`)}
                      </Button>
                    ) : null)}
                  </div>
                  {more(item, reason)}
                </li>
              );
            })}
          </ul>
        </section>
      ) : null}

      {hidden ? (
        <button type="button" className="w-fit max-w-full rounded text-left text-xs leading-5 text-slate-600 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" onClick={() => pickTool("")}>
          {w(`另有 ${hidden} 件用不了 ${mine}`, `${hidden} more ${hidden === 1 ? "does" : "do"} not work in ${mine}`)}
          {" · "}
          <span className="font-medium text-accent underline-offset-2 hover:underline">{w("看全部工具", "See all tools")}</span>
        </button>
      ) : null}
    </div>
  );
}

function More({ item, wanted, reset, lowest, trialUsd, tool, reason }: {
  item: Item; wanted: number; reset: string; lowest: boolean; trialUsd?: number; tool: string; reason?: string | null;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const available = reason == null;
  const refunds = item.sellerRecord && forcedRefundText(forcedRefundCount(item.sellerRecord.claims), t);
  const price = (days: 7 | 30) => t("shareMarket.term.price", { days, amount: money(cost(wanted, item.rateMilli, days)) });
  const parts: [string, React.ReactNode][] = [
    [w("价格", "Price"), [
      (available || item.whole) && price(30),
      available && item.allowSevenDays && price(7),
      !item.whole && discountText(item.rateMilli, w, item.burnMilli),
    ].filter(Boolean).join(" · ")],
    [item.whole ? w("账号大约能用多少", "Estimated capacity") : w("每日额度", "Daily quota"), <Quota item={item} wanted={available ? wanted : 0} />],
    [w("联网与生图", "Search and images"), searchTerms(item.webSearchPricePicos, item.whole, w)],
    [w("可用模型", "Models"), <>{item.models.length ? item.models.join(w("、", ", ")) : w("跟随上游，买后可查", "Whatever the upstream account offers")}<FixedModel model={item.fixedModel} /></>],
    !available ? [item.whole ? w("暂时租不了", "Unavailable") : w("暂时买不了", "Unavailable"), reason] : [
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
    [w("近 7 天", "Last 7 days"), <>
      <Uptime days={item.uptimeDays} average={item.uptimeMilli} watchedMs={item.watchedMs} inline />
      {weekUptime(item.uptimeMilli, item.whole, t, w, item.watchedMs)}
    </>],
  ];
  return (
    <div id={"daily-" + item.id} className="mt-2 grid min-w-0 grid-cols-1 gap-3 rounded-lg bg-slate-50 p-3 text-sm leading-6 text-slate-700 wrap-anywhere sm:p-4">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <span className="min-w-0">
          <strong className={label}>{planName(item, w)}</strong>
          {item.shareName && <> · {item.shareName}</>}
          <SellerNamed source={item.source} />
        </span>
        <VerificationBadge value={item.source?.verification} />
        {item.webSearchPricePicos && <Tag tone="ok">{w("可联网搜索", "Web search")}</Tag>}
        {item.fixedModel && <Tag tone="idle">{w("固定模型", "One model")}</Tag>}
        {lowest && <Tag tone="ok">{w("最低价", "Lowest")}</Tag>}
      </div>
      <div className="grid min-w-0 gap-1 empty:hidden">
        {!worksIn(item, tool) && <span className="text-xs text-amber-800">{w(`用不了 ${toolName(tool)}。`, `Not for ${toolName(tool)}.`)}</span>}
        <div className="flex flex-wrap items-center gap-2 empty:hidden">
          <InterruptionTag steady={item.steady} w={w} />
          {item.answered && <span className="text-xs font-medium text-amber-800">
            {answeredWarning(w)} <InfoHint>{t("shareMarket.change.reportNote")}</InfoHint>
          </span>}
          <PrivateRecord days={item.privateDays} />
          {item.speed?.slow && <Slow />}
          {refunds && <span className="text-xs font-medium text-amber-800">{refunds}</span>}
        </div>
        <BurnNote item={item} dailyUsd={wanted} />
        <UsageTrend value={item.usageComparison} showModel wrap />
        {item.blockedReason !== "quota_blocked" && <LimitLine source={item} />}
        <MaintenanceLine plan={item.maintenance} shop />
      </div>
      <SpeedDetails speed={item.speed} />
      <LimitWindows windows={item.officialLimits?.windows} />
      <SellerHistory record={item.sellerRecord} profile={item.sellerProfile} />
      {!item.own && <SellerNotice source={item.source} trialUsd={trialUsd} />}
      <dl className="grid min-w-0 gap-4 md:grid-cols-2 xl:grid-cols-4">
        {toolsFor(item).length ? (
          <div className="col-span-full min-w-0">
            <dt className="text-xs font-semibold text-slate-900">{w("适用工具", "Tools")}</dt>
            <dd className="[overflow-wrap:anywhere]"><ToolDetail offered={item} /></dd>
          </div>
        ) : null}
        {parts.map(([title, text]) => (
          <div key={title} className="min-w-0">
            <dt className="text-xs font-semibold text-slate-900">{title}</dt>
            <dd className="[overflow-wrap:anywhere]">{text}</dd>
          </div>
        ))}
      </dl>
      {available && <div className="flex justify-end">
        <ShareButton {...offerShare(item, wanted, w)} />
      </div>}
    </div>
  );
}
