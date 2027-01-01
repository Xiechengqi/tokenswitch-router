"use client";
import { LimitLine } from "./limits";
import { MaintenanceLine } from "@/components/market/maintenance";
import { BurnNote, UsageTrend } from "../usage-comparison";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Check, Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { InPlaceTopup } from "@/components/market/in-place-topup";
import { Dialog } from "@/components/market/token/common";
import { SpendWarning } from "@/components/wallet/upcoming-charges";
import { clearBalanceErrand } from "@/lib/balance-errand";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { cn } from "@/lib/utils";
import { replaceCurrentSearch } from "@/lib/url-search";
import { offerParams } from "./route";
import { offerShare } from "./share";
import { ShareButton } from "./share-button";
import { SellerHistory } from "./seller-record";
import { Block, DailyBuyer, WorkTime, choice, chosen, other, daily, discountText, Facts, FixedModel, label, Points, Stepper, sub, useClock, useDaily, useNow, useTask, useWords } from "./common";
import { checkoutAdvice } from "./guidance";
import { SellerNotice } from "./custom-source";
import { endReason, explain } from "./messages";
import { searchTerms, charge, choices, cost, DAY, dayFee, duration, HOUR, money, nearest, nextReset, PERIOD, planName, type Term, type Detail, type Item, type Policy, type Quote, type Subscription } from "./model";
import { ConnectDialog } from "./connect-dialog";
import { ToolSentence, useToolCheck } from "./tools-view";
import { Estimate } from "./whole";

export const FOOTER = "min-h-11 px-5";

/** Asks for a price whenever the order changes, and drops answers to old
 * questions. `null` asks for nothing. */
export function useQuote(path: string | null, body: Record<string, unknown>) {
  const w = useWords();
  const words = React.useRef(w);
  words.current = w;
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const { t } = useLocaleText();
  const key = !rentalsPaused && path && JSON.stringify([path, body]);
  const [version, again] = React.useReducer((n: number) => n + 1, 0);
  const [state, set] = React.useState<{ key: string; quote?: Quote; error?: string }>();
  React.useEffect(() => {
    if (!key) return;
    const controller = new AbortController();
    const [to, data] = JSON.parse(key) as [string, unknown];
    const ask = () =>
      daily<Quote>(to, "POST", data, controller.signal).then(
        (quote) => !controller.signal.aborted && set({ key, quote }),
        (reason) => !controller.signal.aborted && set({ key, error: explain(reason, words.current) }),
      );
    const first = setTimeout(() => void ask(), 250);
    // A quote is good for five minutes.
    const renew = setInterval(() => void ask(), 240_000);
    return () => {
      clearTimeout(first);
      clearInterval(renew);
      controller.abort();
    };
  }, [key, version]);
  const current = state && state.key === key ? state : undefined;
  return { quote: current?.quote, error: rentalsPaused && path ? t("market.rentalsPaused") : current?.error, again };
}

/** The button that pays, or the way to the money that is missing. */
export function usePayment(quote: Quote | undefined, again: () => void) {
  const { session } = useAuth();
  const [topup, setTopup] = React.useState(false);
  const short = quote ? BigInt(quote.funding.shortfallUnits) : 0n;
  const changed = () => {
    if (session?.user?.id) notifyMarketBalanceChanged(session.user.id);
  };
  return {
    short,
    topup,
    openTopup: () => setTopup(true),
    closeTopup: () => setTopup(false),
    funded: () => {
      setTopup(false);
      again();
    },
    changed,
  };
}
export function TopUp({ quote, purpose, onFunded, returnPath, errandLabel }: {
  quote: Quote;
  purpose: string;
  onFunded: () => void;
  returnPath?: string | null;
  errandLabel?: string;
}) {
  const needed = BigInt(quote.funding.availableUnits) + BigInt(quote.funding.shortfallUnits);
  return (
    <InPlaceTopup active purpose={purpose} requiredUnits={needed.toString()} idPrefix="daily-topup" returnPath={returnPath} errandLabel={errandLabel} onFunded={onFunded} />
  );
}
/** `refund` arrives with the order, so it is not part of the balance yet. */
export function Balance({ quote, amount, refund = 0n }: { quote?: Quote; amount: bigint; refund?: bigint }) {
  const w = useWords();
  if (!quote) return <p className={cn(sub, "min-h-5")}>{w("正在核对余额…", "Checking your balance…")}</p>;
  const available = BigInt(quote.funding.availableUnits);
  const short = BigInt(quote.funding.shortfallUnits);
  return (
    <>
      <p className={cn(sub, "flex flex-wrap justify-between gap-x-4 tabular-nums")}>
        <span>{w("钱包余额", "Balance")} {money(available - refund)}</span>
        {short > 0n ? (
          <strong className="font-semibold text-rose-700">{w(`还差 ${charge(short)}`, `${charge(short)} short`)}</strong>
        ) : (
          <span>{w(`付款后剩 ${money(available - amount)}`, `${money(available - amount)} after paying`)}</span>
        )}
      </p>
      {short === 0n && quote.refundUnits == null && <SpendWarning amount={amount} />}
    </>
  );
}

export function TermPicker({ value, onChange, dailyUsd, rate, next }: {
  value: Term; onChange: (days: Term) => void; dailyUsd: number; rate: number; next?: boolean;
}) {
  const { t } = useLocaleText();
  return (
    <fieldset className="min-w-0">
      <legend className={cn(label, "mb-2")}>{t(next ? "shareMarket.term.pickNext" : "shareMarket.term.pick")}</legend>
      <div className="flex flex-wrap gap-2">
        {([7, PERIOD] as const).map((days) => (
          <button type="button" key={days} className={cn(choice, value === days ? chosen : other)}
            aria-pressed={value === days} onClick={() => onChange(days)}>
            {t("shareMarket.term.price", { days, amount: money(cost(dailyUsd, rate, days)) })}
          </button>
        ))}
      </div>
    </fieldset>
  );
}

export function Buy({ item, tool = "", trialUsd, wanted, initialStart, initialDays, close, done }: { item: Item; tool?: string; trialUsd?: number; wanted: number; initialDays?: Term; initialStart?: "now" | "next"; close: () => void; done: (id: string) => void }) {
  const { t } = useLocaleText();
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  const options = choices(item);
  const [amount, setAmount] = React.useState(() => nearest(options, wanted) ?? wanted);
  const { usual } = React.useContext(DailyBuyer);
  const advice = item.whole ? null : checkoutAdvice(usual, amount, options, w);
  const suggested = advice?.suggested;
  const [days, setDays] = React.useState<Term>(item.allowSevenDays && initialDays === 7 ? 7 : PERIOD);
  const left = nextReset(now) - now;
  const [today, setToday] = React.useState(initialStart ? initialStart === "now" : left > 6 * HOUR);
  const start = today ? "now" : "next";
  const { quote, error, again } = useQuote(options.length ? "quotes" : null, { offerId: item.id, dailyUsd: amount, days, start });
  React.useEffect(() => {
    replaceCurrentSearch((query) => {
      query.delete("days");
      query.delete("whole");
      offerParams(item, amount, days).forEach((value, key) => query.set(key, value));
      query.set("buy", item.id);
      query.set("start", start);
    });
  }, [item, amount, days, start]);
  const pay = usePayment(quote, again);
  const task = useTask();
  const check = useToolCheck(item, tool, item.whole ? "rent" : "buy");
  const [ordered, setOrdered] = React.useState("");
  // The same order retried after a lost answer must not become a second one.
  const requestKey = React.useRef({ quote: "", key: "" });
  const total = quote ? BigInt(quote.amountUnits) : cost(amount, item.rateMilli, days);
  const rate = quote?.rateMilli ?? item.rateMilli;
  const offered = { ...item, ...quote?.service };
  const name = planName(offered, w);
  const title = item.whole ? w(`整租 ${name}`, `Rent the whole ${name}`) : w(`购买 ${name}`, `Buy ${name}`);
  const { session } = useAuth();
  const offerPath = `/share-market/?view=catalog&buy=${encodeURIComponent(item.id)}&`;
  const returnPath = `${offerPath}dailyUsd=${amount}&start=${start}${days === 7 ? "&days=7" : ""}${tool ? `&tool=${tool}` : ""}`;
  const errandLabel = item.whole
    ? w(`整租 ${name}`, `Whole ${name}`)
    : w(`${name} 每天 $${amount}`, `${name}, $${amount}/day`);

  if (ordered) return <Progress id={ordered} amount={total} close={() => done(ordered)} />;
  if (pay.topup && quote)
    return (
      <Dialog title={title} close={close} footer={<Button variant="outline" className={FOOTER} onPress={pay.closeTopup}>{w("返回订单", "Back")}</Button>}>
        <TopUp quote={quote} purpose={w(`这笔订单还差 ${charge(pay.short)}`, `This order is ${charge(pay.short)} short`)} returnPath={returnPath} errandLabel={errandLabel} onFunded={pay.funded} />
      </Dialog>
    );
  const order = () =>
    task.run(async () => {
      if (!quote) return;
      if (requestKey.current.quote !== quote.id) requestKey.current = { quote: quote.id, key: crypto.randomUUID() };
      try {
        const made = await daily<Subscription>("subscriptions", "POST", { quoteId: quote.id, requestKey: requestKey.current.key });
        pay.changed();
        if (session?.user?.id) clearBalanceErrand(session.user.id, offerPath);
        setOrdered(made.id);
      } catch (reason) {
        again();
        throw reason;
      }
    });
  const starts: [boolean, string, string][] = [
    [true, w("现在开始", "Start now"), w(`今天算第 1 天，还能用 ${duration(left, w)}`, `Today is day 1, ${duration(left, w)} left`)],
    [false, w("下次重置时开始", "Start at the next reset"), t("shareMarket.term.start", { time: clock.at(nextReset(now)), days })],
  ];
  return (
    <Dialog
      title={title}
      subtitle={item.shareName}
      close={close}
      footer={check.footer(
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("取消", "Cancel")}</Button>
          {pay.short > 0n ? (
            <Button variant="primary" className={FOOTER} isDisabled={check.held} onPress={pay.openTopup}>{w(`充值 ${charge(pay.short)}`, `Add ${charge(pay.short)}`)}</Button>
          ) : (
            <Button variant="primary" className={FOOTER} isDisabled={!quote || task.busy || check.held} onPress={() => void order()}>
              {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
              {w(`支付 ${money(total)}`, `Pay ${money(total)}`)}
            </Button>
          )}
        </>,
      )}
    >
      <BurnNote item={item} dailyUsd={amount} sorting />
      <UsageTrend value={item.usageComparison} showModel wrap />
      <MaintenanceLine plan={quote ? quote.maintenance : item.maintenance} shop />
      <LimitLine source={quote ?? item} context={item.whole ? "whole" : "daily"} />
      <SellerHistory record={quote?.sellerRecord ?? item.sellerRecord} profile={item.sellerProfile} />
      <ToolSentence offered={item} />
      <p className={sub}>{searchTerms(quote ? quote.webSearchPricePicos : item.webSearchPricePicos, item.whole, w)}</p>
      {!item.own && <SellerNotice source={offered.source} trialUsd={trialUsd} />}
      {item.whole ? (
        <div className="grid gap-1">
          <p className={label}>{w("整个 Share 归你，不设每日额度", "The whole Share, without a daily quota")}</p>
          <Estimate rate={rate} capacity={item.capacity} />
          <span className={cn(sub, "tabular-nums")}>
            {item.maxParallel === null ? w("同时请求数不限。", "Any number of requests at once.") : w(`最多 ${item.maxParallel} 个请求同时进行。`, `Up to ${item.maxParallel} requests at once.`)}
            {w("实际能用多少由官方限额决定。", " The provider's own limits decide how much you can use.")}
          </span>
        </div>
      ) : (
        <div className="grid gap-2">
          <p className={label}>{w("每日额度", "Daily quota")}</p>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <Stepper id="daily-buy" name={w("每日额度，美元", "Daily quota in dollars")} value={amount} options={options} onChange={setAmount} />
            <span className={cn(sub, "min-w-0 wrap-anywhere tabular-nums")}>
              {quote?.parallelLimit != null && quote.minParallel != null && t("shareMarket.queue.atOnce", { max: quote.parallelLimit, min: quote.minParallel })}
              <br />
              {w(`这个订阅可买 $${options[0]}～$${options.at(-1)}`, `$${options[0]} to $${options.at(-1)} available`)}
            </span>
          </div>
          <WorkTime items={[offered]} daily={amount} />
          {advice && (
            <div className={cn(sub, "flex min-w-0 flex-wrap items-center gap-2 text-amber-800")} role="status">
              <span>{advice.warning}</span>
              {suggested !== undefined && (
                <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={() => setAmount(suggested)}>
                  {w(`改成 $${suggested}`, `Change to $${suggested}`)}
                </Button>
              )}
            </div>
          )}
          <Block total={item.totalDailyUsd} sold={item.soldParts} mine={amount} />
        </div>
      )}
      {item.allowSevenDays && (
        <div className="flex min-w-0 flex-wrap items-end justify-between gap-2">
          <TermPicker value={days} onChange={setDays} dailyUsd={amount} rate={rate} />
          <ShareButton quiet {...offerShare({ ...offered, rateMilli: rate }, amount, w, days)} />
        </div>
      )}
      <fieldset className="grid gap-2">
        <legend className={cn(label, "mb-2")}>{w("什么时候开始", "When to start")}</legend>
        <div className="grid gap-2 sm:grid-cols-2">
          {starts.map(([value, name, hint]) => (
            <label key={String(value)} className={cn("grid cursor-pointer gap-0.5 rounded-lg border px-3 py-2.5 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring", today === value ? "border-sky-300 bg-sky-50" : "border-input bg-white hover:border-slate-400")}>
              <input type="radio" name="daily-start" className="sr-only" checked={today === value} onChange={() => setToday(value)} />
              <span className="text-sm font-semibold text-slate-900">{name}</span>
              <span className={sub}>{hint}</span>
            </label>
          ))}
        </div>
      </fieldset>
      <div className="grid gap-2 rounded-lg bg-slate-50 px-4 py-3">
        <Facts
          rows={[
            [item.whole ? w("整个 Share", "The whole Share") : `$${amount}${w("/天", "/day")} · ${discountText(rate, w, item.burnMilli)}`, money(dayFee(amount, rate)) + w("/天", "/day")],
            [w("天数", "Days"), "× " + days],
            [<span key="t" className="font-semibold text-slate-900">{t("shareMarket.term.pay", { days })}</span>, <b key="v" className="text-xl font-semibold">{money(total)}</b>],
          ]}
        />
        <Balance quote={quote} amount={total} />
      </div>
      <FixedModel model={offered.fixedModel} />
      <Points>
        {(item.whole ? [
          w("租期内这个账号不会再卖给别人，也不对外免费开放。", "For the whole time nobody else can buy or use the account."),
          w("中断多久退多久的钱，每天自动结算。官方限额用完不算中断。", "Downtime is refunded by its length, day by day. A used-up official limit is not downtime."),
          w("车主每天最多自查 $5，用量对你公开；超出算私用，你可以退掉剩余天数。", "The seller may check the account with up to $5 a day, and you see it. Beyond that you can leave and get the remaining days back."),
          w("累计 48 小时用不了，或账号降了档，也可以退掉剩余天数。", "The same after 48 hours of downtime, or if the plan is downgraded."),
          t("shareMarket.change.terms"),
        ] : [
          w("用不了的时间，按没用完的额度自动退款，每天结算。", "Downtime is refunded automatically for the quota you did not use, day by day."),
          w("连续 48 小时，或 7 天内累计 48 小时用不了，可以退掉剩余天数。", "After 48 hours of downtime, in a row or within 7 days, you can leave and get the remaining days back."),
          item.allowSevenDays ? t("shareMarket.term.auto", { days, other: days === 7 ? PERIOD : 7 }) : t("shareMarket.term.fixed", { days }),
          t("shareMarket.term.rate"),
        ])}
      </Points>
      {task.error || error ? <Alert status="danger">{task.error || error}</Alert> : null}
    </Dialog>
  );
}

/** From reservation to access. Closing it changes nothing: the order goes on. */
export function Progress({ id, amount, trial, close }: { id: string; amount?: bigint; trial?: boolean; close: () => void }) {
  const w = useWords();
  const clock = useClock();
  const { session } = useAuth();
  const [settled, settle] = React.useState(false);
  const [connecting, connect] = React.useState(false);
  const [version, refresh] = React.useReducer((v: number) => v + 1, 0);
  const { data } = useDaily<Detail>("me/subscriptions/" + id, version, settled ? 0 : 2000);
  const scheduled = !!data?.pending?.scheduled;
  const failed = !!data && (data.status === "closing" || data.status === "ended");
  const running = data?.status === "active" && !data.pending;
  const over = scheduled || failed || running;
  const actor = session?.user?.id;
  React.useEffect(() => {
    if (!over) return;
    settle(true);
    if (actor) notifyMarketBalanceChanged(actor);
  }, [over, actor]);
  const ready = running && !!data.shareName;
  if (ready && connecting) return <ConnectDialog s={data} close={close} changed={refresh} />;
  const steps = trial
    ? [w("申请试用", "Ask for a trial"), w("等待车主的 Client 确认", "Wait for the seller's Client"), w("开放额度", "Open the quota")]
    : [w(`冻结 ${money(amount ?? 0n)}`, `Reserve ${money(amount ?? 0n)}`), w("等待车主的 Client 确认", "Wait for the seller's Client"), w("扣款并开放额度", "Charge and open the quota")];
  const at = running ? 3 : 1;
  const title = failed ? w("没有开通", "It did not start") : running ? w("已生效", "It is ready") : scheduled ? w("已预订", "Reserved") : w("正在开通", "Starting");
  return (
    <Dialog
      title={title}
      close={close}
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant={ready ? "outline" : "primary"} className={FOOTER} onPress={close}>
            {over ? w("查看我的订阅", "My subscriptions") : w("先关掉，稍后再看", "Close for now")}
          </Button>
          {ready && <Button variant="primary" className={FOOTER} onPress={() => connect(true)}>{w("接入工具", "Connect a tool")}</Button>}
        </div>
      }
    >
      {scheduled ? (
        <p className="leading-6 text-slate-700">
          {w(
            `${clock.at(data!.pending!.firstDay * DAY)} 开始。钱已冻结，到时候车主的 Client 确认后才扣款。`,
            `It starts ${clock.at(data!.pending!.firstDay * DAY)}. The money is reserved and only charged once the seller's Client confirms.`,
          )}
        </p>
      ) : failed ? (
        <Alert status="warning">{trial ? endReason("trial_failed", w) : w("车主的 Client 没有确认，没有扣款，冻结的钱已退回。", "The seller's Client did not confirm. Nothing was charged and the money is free again.")}</Alert>
      ) : (
        <ol aria-live="polite" className="grid gap-3">
          {steps.map((step, index) => (
            <li key={index} className={cn("flex gap-3", index > at ? "text-slate-500" : "text-slate-900")}>
              <span aria-hidden className={cn("grid size-6 shrink-0 place-items-center rounded-full border", index < at ? "border-emerald-200 bg-emerald-50 text-emerald-700" : "border-slate-300 bg-white")}>
                {index < at ? <Check className="size-3.5" /> : index === at ? <Loader2 className="size-3.5 animate-spin motion-reduce:animate-none" /> : null}
              </span>
              <span className="leading-6">
                {step}
                {index === 1 && at === 1 && !trial ? <span className={cn(sub, "block")}>{w("一般几秒钟。对方没确认就不扣款，冻结的钱会退回。", "Usually seconds. Without a confirmation nothing is charged.")}</span> : null}
              </span>
            </li>
          ))}
        </ol>
      )}
    </Dialog>
  );
}

export function Trial({ item, tool = "", policy, close, done }: { item: Item; tool?: string; policy: Policy; close: () => void; done: () => void }) {
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const w = useWords();
  const task = useTask();
  const check = useToolCheck(item, tool, "trial");
  const [started, setStarted] = React.useState("");
  if (started) return <Progress trial id={started} close={done} />;
  const amount = "$" + policy.trialUsdMicros / 1_000_000;
  return (
    <Dialog
      title={w(`试用 ${planName(item, w)}`, `Try ${planName(item, w)}`)}
      subtitle={item.shareName}
      close={close}
      footer={check.footer(
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("取消", "Cancel")}</Button>
          <Button
            variant="primary"
            className={FOOTER}
            isDisabled={rentalsPaused || task.busy || check.held}
            onPress={() => void task.run(async () => setStarted((await daily<Subscription>("trials", "POST", { offerId: item.id })).id))}
          >
            {w("开始试用", "Start the trial")}
          </Button>
        </>,
      )}
    >
      <BurnNote item={item} dailyUsd={policy.trialUsdMicros / 1_000_000} />
      <UsageTrend value={item.usageComparison} showModel />
      <MaintenanceLine plan={item.maintenance} shop />
      <LimitLine source={item} context="trial" />
      <SellerHistory record={item.sellerRecord} profile={item.sellerProfile} />
      {!item.own && <SellerNotice source={item.source} />}
      <ToolSentence offered={item} />
      <p className={sub}>{searchTerms(item.webSearchPricePicos, item.whole, w)}</p>
      <p className="leading-6 text-slate-700">{w(`给你 ${amount} 额度，${policy.trialHours} 小时内有效，不收费。`, `${amount} of quota for ${policy.trialHours} hours, free of charge.`)}</p>
      <FixedModel model={item.fixedModel} />
      <Points>
        {[
          w("用完或到时间就停止，不会自动扣款。", "It stops when used up or out of time. Nothing is charged."),
          w("满意再点“正式购买”。试用不会替你留位置。", "Buy it if you like it. A trial does not keep a place for you."),
          w("每个车主的同一个 Share 只能试一次。", "One trial per Share."),
        ]}
      </Points>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}
