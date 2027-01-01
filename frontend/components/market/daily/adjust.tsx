"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useAuth } from "@/components/auth/auth-provider";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog } from "@/components/market/token/common";
import { clearBalanceErrand } from "@/lib/balance-errand";
import { cn } from "@/lib/utils";
import { Balance, TermPicker, TopUp, usePayment, useQuote } from "./checkout";
import { DailyBuyer, choice, chosen, daily, discountText, FixedModel, label, other, Stepper, sub, useClock, useTask, useWords } from "./common";
import { charge, cost, money, planName, shortDays, STEP, used, type Subscription, type Term } from "./model";

/** One control for three things: up grows now, down shrinks the next period,
 * zero ends it. The picture shows both periods before anything is confirmed. */
export function Adjust({ sub: s, close, done, suggested }: { sub: Subscription; close: () => void; done: () => void; suggested?: number }) {
  const w = useWords();
  const { t } = useLocaleText();
  const clock = useClock();
  const [value, setValue] = React.useState(suggested ?? s.nextDailyUsd);
  const task = useTask();
  const current = s.currentDailyUsd;
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const room = rentalsPaused ? 0 : s.expansion?.availableDailyUsd ?? 0;
  const options = [0];
  for (let amount = s.nextMinDailyUsd; amount <= current + room; amount += STEP) options.push(amount);
  const grows = value > current;
  const nextDaily = grows && s.nextDailyUsd < current ? s.nextDailyUsd : value;
  const short = shortDays(s.recentUsage, nextDaily);
  const [term, setTerm] = React.useState<Term>();
  const nextDays = s.allowSevenDays && nextDaily ? term ?? s.nextPeriodDays : s.nextPeriodDays;
  const changeDays = nextDays !== s.nextPeriodDays ? nextDays : undefined;
  const unchanged = value === s.nextDailyUsd && !changeDays;
  const { quote, error, again } = useQuote(grows ? `me/subscriptions/${s.id}/expansion-quotes` : null, { toDailyUsd: value });
  const pay = usePayment(quote, again);
  const requestKey = React.useRef({ quote: "", key: "" });
  const end = s.periodEndMs ?? Date.now();
  const days = s.expansion?.days ?? 0;
  const rate = s.renewal?.rateMilli ?? s.lockedRateMilli ?? 0;
  const growRate = s.expansion?.rateMilli ?? rate;
  const extra = quote ? BigInt(quote.amountUnits) : cost(value - current, growRate, days);
  const next = t("shareMarket.term.next", { daily: nextDaily, days: nextDays, amount: money(cost(nextDaily, rate, nextDays)) });
  const title = w("调整额度", "Change the quota");
  const { session } = useAuth();
  const returnPath = `/share-market/?view=mine&daily=${encodeURIComponent(s.id)}&adjust=1`;

  if (pay.topup && quote)
    return (
      <Dialog title={title} close={close} footer={<Button variant="outline" className="min-h-11 px-5" onPress={pay.closeTopup}>{w("返回", "Back")}</Button>}>
        <TopUp quote={quote} purpose={w(`这次扩容还差 ${charge(pay.short)}`, `Growing is ${charge(pay.short)} short`)} returnPath={returnPath} errandLabel={w(`${planName(s, w)} 扩容`, `More quota on ${planName(s, w)}`)} onFunded={pay.funded} />
      </Dialog>
    );

  const save = () =>
    task.run(async () => {
      try {
        if (grows) {
          if (!quote) return;
          if (requestKey.current.quote !== quote.id) requestKey.current = { quote: quote.id, key: crypto.randomUUID() };
          await daily(`me/subscriptions/${s.id}/expansions`, "POST", { quoteId: quote.id, requestKey: requestKey.current.key, nextPeriodDays: changeDays });
          pay.changed();
          if (session?.user?.id) clearBalanceErrand(session.user.id, returnPath);
        } else await daily(`me/subscriptions/${s.id}/next`, "PUT", { dailyUsd: value, days: changeDays, revision: s.revision });
      } catch (reason) {
        again();
        throw reason;
      }
      done();
    });
  const action = unchanged
    ? w("没有改动", "No change")
    : grows
      ? w(`支付 ${money(extra)} 并扩容`, `Pay ${money(extra)} and grow`)
      : value === 0
        ? w("到期后取消", "Cancel at the end")
        : t("shareMarket.term.save");
  const [headline, text] = unchanged
    ? [w("往上加，马上生效；往下减，下期生效", "More starts now. Less starts next period."), w("减到 0 就是到期取消。", "Zero cancels at the end of the period.")]
    : grows
      ? [w("马上生效", "It starts right away"), t("shareMarket.term.grow", {
          daily: value, extra: value - current, days, rate: discountText(growRate, w), amount: money(extra),
        })]
      : value === 0
        ? [w(`${clock.at(end)} 到期后结束`, `It ends ${clock.at(end)}`), w("在那之前照常使用，不再扣款。到期前随时可以改回来。", "It works as usual until then and nothing more is charged. You can change your mind until it ends.")]
        : [w(`${clock.at(end)} 起生效`, `It starts ${clock.at(end)}`), null];
  const quick = [current, ...((s.expansion?.availableDailyUsd ?? 0) >= current && current ? [current * 2] : [])];
  return (
    <Dialog
      title={title}
      subtitle={`${planName({ ...s, ...quote?.service }, w)} · ${s.shareName ?? ""}`}
      close={close}
      footer={
        <>
          <Button variant="ghost" className="min-h-11 px-5" onPress={close}>{w("先不改", "Not now")}</Button>
          {grows && pay.short > 0n ? (
            <Button variant="primary" className="min-h-11 px-5" onPress={pay.openTopup}>{w(`充值 ${charge(pay.short)}`, `Add ${charge(pay.short)}`)}</Button>
          ) : (
            <Button variant="primary" className="min-h-11 px-5" isDisabled={unchanged || task.busy || (grows && !quote)} onPress={() => void save()}>{action}</Button>
          )}
        </>
      }
    >
      <div className="grid gap-2">
        <p className={label}>{w("每日额度改为", "New daily quota")}</p>
        <div className="flex flex-wrap items-center gap-2">
          <Stepper id="daily-adjust" name={w("新的每日额度，美元", "New daily quota in dollars")} value={value} options={options} onChange={setValue} />
          {quick.map((amount, index) => (
            <button key={amount} type="button" disabled={rentalsPaused && amount > current} aria-pressed={value === amount} className={cn(choice, value === amount ? chosen : other, "disabled:opacity-50")} onClick={() => setValue(amount)}>
              ${amount} {index ? w("翻倍", "double") : w("现在", "now")}
            </button>
          ))}
          <button type="button" aria-pressed={value === 0} className={cn(choice, value === 0 ? chosen : other)} onClick={() => setValue(0)}>
            {w("取消订阅", "Cancel")}
          </button>
        </div>
        <p className={sub}>
          {rentalsPaused ? t("market.rentalsPaused")
            : s.expansion ? w(`车主还剩 $${room}/天 可以加。`, `The seller has $${room} a day left.`)
            : s.status !== "active" ? w("续订完成后才能加额度。", "You can add quota once the renewal is done.")
            : w("车主暂停了销售，现在只能缩小或取消。", "The seller has paused sales: you can only shrink or cancel.")}
        </p>
      </div>
      {s.allowSevenDays && nextDaily > 0 && !s.renewal?.declined && (
        <TermPicker next value={nextDays} onChange={setTerm} dailyUsd={nextDaily} rate={rate} />
      )}
      {s.recentUsage && (
        <p className="text-sm leading-6 tabular-nums text-slate-700" aria-live="polite">
          {t("shareMarket.fit.peak", { days: s.recentUsage.days, peak: used(s.recentUsage.peakPicos).toFixed(2) })}{" "}
          {short > 0 && <strong className="font-medium text-amber-800">
            {t("shareMarket.fit.short", { count: short })}
          </strong>}
        </p>
      )}
      <Plan now={grows ? value : current} was={current} next={nextDaily} days={days} end={clock.day(end)} />
      <div aria-live="polite" className="rounded-lg bg-slate-50 px-4 py-3 text-sm leading-6 text-slate-700">
        <strong className="block font-semibold text-slate-900">{headline}</strong>
        {text}
        {nextDaily > 0 && !s.renewal?.declined && <p className="tabular-nums">{w("下期", "Next period")} · {next}</p>}
        {grows ? <div className="mt-2"><Balance quote={quote} amount={extra} /></div> : null}
      </div>
      <FixedModel model={quote?.service ? quote.service.fixedModel : s.fixedModel} />
      {s.renewal?.declined && value ? (
        <p className={sub}>{w("车主已选择到期不再续给你，下期不会开始，也不扣款。", "The seller will not renew: the next period does not start and is not charged.")}</p>
      ) : s.renewal?.needsConfirmation && value ? (
        <p className={sub}>{t("shareMarket.change.onCard")}</p>
      ) : null}
      {task.error || error ? <Alert status="danger">{task.error || error}</Alert> : null}
    </Dialog>
  );
}

function Plan({ now, was, next, days, end }: { now: number; was: number; next: number; days: number; end: string }) {
  const w = useWords();
  const top = Math.max(now, next, was);
  const height = (amount: number) => Math.round((amount / top) * 72);
  const perDay = (amount: number) => `$${amount}${w("/天", "/day")}`;
  const strong = "mb-1 text-sm font-semibold tabular-nums text-slate-900";
  return (
    <div role="img" aria-label={w(`到 ${end} 每天 $${now}，之后每天 $${next}`, `$${now} a day until ${end}, then $${next} a day`)} className="grid grid-cols-2 items-end gap-x-1">
      <div className="grid border-b border-slate-400 pb-0.5">
        <span className={strong}>{perDay(now)}</span>
        {now > was ? <span className="grid place-items-center rounded-t bg-accent text-xs font-semibold text-white" style={{ height: height(now - was) }}>{height(now - was) >= 18 ? `+$${now - was}` : null}</span> : null}
        <span className={cn("bg-[#93b4ff]", now > was ? "rounded-b" : "rounded")} style={{ height: height(was) }} />
      </div>
      <div className="grid border-b border-slate-400 pb-0.5">
        <span className={strong}>{next ? perDay(next) : w("结束", "Ends")}</span>
        <span className={cn("rounded", next ? (next < was ? "bg-accent" : "bg-[#93b4ff]") : "border border-dashed border-slate-400")} style={{ height: height(next || was) }} />
      </div>
      <span className={cn(sub, "mt-1.5")}>{days ? w(`今天，本期还剩 ${days} 天`, `Today, ${days} days left`) : w("本期", "This period")}</span>
      <span className={cn(sub, "mt-1.5")}>{w(`${end}起，下期`, `From ${end}, next period`)}</span>
    </div>
  );
}
