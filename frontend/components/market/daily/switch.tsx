"use client";
import { LimitLine } from "./limits";
import { MaintenanceLine } from "@/components/market/maintenance";

import { BurnNote } from "../usage-comparison";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useAuth } from "@/components/auth/auth-provider";
import { Dialog, Empty } from "@/components/market/token/common";
import { clearBalanceErrand } from "@/lib/balance-errand";
import { cn } from "@/lib/utils";
import { Balance, FOOTER, Progress, TermPicker, TopUp, usePayment, useQuote } from "./checkout";
import { SellerNamed, SellerNotice } from "./custom-source";
import { SellerHistory } from "./seller-record";
import { SpeedLine } from "./speed";
import { daily, Discount, Facts, FixedModel, label, Points, Stepper, sub, Tag, useTask, useWords, Who } from "./common";
import { searchTerms, charge, cost, money, percent, nearestReplacement, PERIOD, type Term, planName, replacements, type Item, type Policy, type Subscription } from "./model";

/** From a Share that keeps failing to another one. The server leaves and buys
 * in one step, so nobody is charged twice or left without either. */
export function Switch({ from, shop, policy, close, done }: { from: Subscription; shop: Item[]; policy?: Policy; close: () => void; done: (id: string) => void }) {
  const w = useWords();
  const { t } = useLocaleText();
  const [term, setTerm] = React.useState<Term>(from.periodDays);
  const [amount, setAmount] = React.useState(from.currentDailyUsd);
  const options = replacements(shop, from, amount);
  const near = options.length ? undefined : nearestReplacement(shop, from, amount);
  const [picked, pick] = React.useState("");
  const chosen = options.find((item) => item.id === picked) ?? options[0];
  const days = chosen?.allowSevenDays ? term : PERIOD;
  const { quote, error, again } = useQuote(chosen ? `me/subscriptions/${from.id}/switch-quotes` : null, { offerId: chosen?.id, dailyUsd: amount, days });
  const pay = usePayment(quote, again);
  const task = useTask();
  const [ordered, setOrdered] = React.useState("");
  const requestKey = React.useRef({ quote: "", key: "" });
  const { whole } = from;
  const title = w("换一个 Share", "Switch to another Share");
  const { session } = useAuth();
  const returnPath = `/share-market/?view=mine&daily=${encodeURIComponent(from.id)}`;
  const total = quote ? BigInt(quote.amountUnits) : chosen ? cost(amount, chosen.rateMilli, days) : 0n;
  const refund = BigInt(quote?.refundUnits ?? 0);
  const due = total - refund;

  if (ordered) return <Progress id={ordered} amount={total} close={() => done(ordered)} />;
  if (pay.topup && quote)
    return (
      <Dialog title={title} close={close} footer={<Button variant="outline" className={FOOTER} onPress={pay.closeTopup}>{w("返回订单", "Back")}</Button>}>
        <TopUp quote={quote} purpose={w(`算上退款还差 ${charge(pay.short)}`, `Still ${charge(pay.short)} short after the refund`)} returnPath={returnPath} errandLabel={w(`把 ${planName(from, w)} 换成新的 Share`, `Switching ${planName(from, w)}`)} onFunded={pay.funded} />
      </Dialog>
    );
  const order = () =>
    task.run(async () => {
      if (!quote) return;
      if (requestKey.current.quote !== quote.id) requestKey.current = { quote: quote.id, key: crypto.randomUUID() };
      try {
        const made = await daily<Subscription>(`me/subscriptions/${from.id}/switch`, "POST", { quoteId: quote.id, requestKey: requestKey.current.key });
        pay.changed();
        if (session?.user?.id) clearBalanceErrand(session.user.id, returnPath);
        setOrdered(made.id);
      } catch (reason) {
        again();
        throw reason;
      }
    });
  return (
    <Dialog
      title={title}
      subtitle={`${w("现在用的是", "Now")} ${planName(from, w)} · ${from.shareName ?? ""}`}
      close={close}
      footer={
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("取消", "Cancel")}</Button>
          {pay.short > 0n ? (
            <Button variant="primary" className={FOOTER} onPress={pay.openTopup}>{w(`充值 ${charge(pay.short)}`, `Add ${charge(pay.short)}`)}</Button>
          ) : (
            <Button variant="primary" className={FOOTER} isDisabled={!quote || task.busy} onPress={() => void order()}>
              {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
              {!quote ? w("换过去", "Switch") : due > 0n ? w(`换过去，付 ${charge(due)}`, `Switch and pay ${charge(due)}`) : w("换过去，不用补钱", "Switch, nothing to pay")}
            </Button>
          )}
        </>
      }
    >
      {chosen && !chosen.own && <SellerNotice source={quote?.service ? quote.service.source : chosen.source} />}
      {whole ? null : (
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
          <p className={label}>{w("每日额度", "Daily quota")}</p>
          <Stepper id="daily-switch" size="sm" name={w("每日额度，美元", "Daily quota in dollars")} value={amount} min={policy?.minDailyUsd} onChange={setAmount} />
        </div>
      )}
      {options.length ? (
        <fieldset className="grid min-w-0 gap-2">
          <legend className={cn(label, "mb-2")}>{w("换到哪个", "Switch to")}</legend>
          <div className="grid max-h-72 min-w-0 gap-2 overflow-y-auto">
            {options.map((item) => (
              <label
                key={item.id}
                className={cn(
                  "flex min-w-0 cursor-pointer flex-wrap items-center justify-between gap-x-4 gap-y-1 rounded-lg border px-3 py-2.5 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring",
                  item === chosen ? "border-sky-300 bg-sky-50" : "border-input bg-white hover:border-slate-400",
                )}
              >
                <input type="radio" name="daily-switch-to" className="sr-only" checked={item === chosen} onChange={() => pick(item.id)} />
                <Who offered={item === chosen ? { ...item, ...quote?.service } : item} tag={<>{(item === chosen && quote?.service ? quote.service.fixedModel : item.fixedModel) ? <Tag tone="idle">{w("固定模型", "One model")}</Tag> : null}{item.steady ? null : <Tag tone="warn">{w("常中断", "Often down")}</Tag>}</>}>
                  {item.shareName}<SellerNamed source={item.source} /> · {item.uptimeMilli === null ? w("刚上架", "New") : w(`近 7 天可用 ${percent(item.uptimeMilli)}`, `${percent(item.uptimeMilli)} uptime`)}
                  {item.sellerProfile?.id && item.sellerProfile.id === from.seller?.sellerProfile?.id && (
                    <span className="block">{t("shareMarket.switch.sameSeller")}</span>
                  )}
                  <SpeedLine speed={item === chosen && quote ? quote.speed : item.speed} showModel />
                </Who>
                <span className="ml-auto flex items-center gap-2 tabular-nums">
                  {whole ? null : <Discount rate={item.rateMilli} burn={item.burnMilli} />}
                  <b className="text-sm font-semibold text-slate-900">{t("shareMarket.term.price", { days: item.allowSevenDays ? term : PERIOD, amount: money(cost(amount, item.rateMilli, item.allowSevenDays ? term : PERIOD)) })}</b>
                </span>
                <BurnNote item={item} dailyUsd={amount} />
              </label>
            ))}
          </div>
        </fieldset>
      ) : (
        <Empty>
          <p>
            {whole
              ? w("现在没有别的 Share 可以整租。可以先退出并退款，再按每日额度买。", "No other whole Share is for rent right now. You can leave with a refund and buy a daily quota instead.")
              : near
              ? w(`现在没有别的 Share 能提供 $${amount}/天。`, `No other Share offers $${amount} a day right now.`)
              : w("现在没有别的 Share 可以换。可以先退出并退款，或继续用。", "There is no other Share to switch to right now. You can leave with a refund, or stay.")}
          </p>
          {near && !whole ? <Button size="sm" variant="outline" className="mt-3 h-9 tabular-nums" onPress={() => setAmount(near)}>{w(`看看 $${near}/天 的`, `Show $${near} a day`)}</Button> : null}
        </Empty>
      )}
      {chosen ? (
        <>
          <MaintenanceLine plan={quote ? quote.maintenance : chosen.maintenance} shop />
          <LimitLine source={quote ?? chosen} context={chosen.whole ? "whole" : "daily"} />
          <SellerHistory record={quote?.sellerRecord ?? chosen.sellerRecord} profile={chosen.sellerProfile} />
          <p className={sub}>{searchTerms(quote ? quote.webSearchPricePicos : chosen.webSearchPricePicos, chosen.whole, w)}</p>
          {chosen.allowSevenDays && <TermPicker value={days} onChange={setTerm} dailyUsd={amount} rate={quote?.rateMilli ?? chosen.rateMilli} />}
          <div className="grid gap-2 rounded-lg bg-slate-50 px-4 py-3">
            <Facts
              rows={[
                [whole ? w("新的 30 天，整租", "30 new days, the whole Share") : t("shareMarket.term.switch", { daily: amount, days }), money(total)],
                [w("现在这个退给你", "Refund for the current one"), quote ? money(-refund) : "…"],
                [
                  <span key="t" className="font-semibold text-slate-900">{due >= 0n ? w("实际付", "To pay") : w("多出的回到钱包", "Back to your wallet")}</span>,
                  <b key="v" className="text-xl font-semibold">{quote ? due < 0n ? money(-due) : charge(due) : "…"}</b>,
                ],
              ]}
            />
            <Balance quote={quote} amount={total} refund={refund} />
          </div>
          <FixedModel model={quote?.service ? quote.service.fixedModel : chosen.fixedModel} />
          <Points>
            {[
              t("shareMarket.term.switchNow", { days }),
              w("API Key 不变，在“连接”里换成新地址就能用。", "Your API key stays the same. Take the new address from Connect."),
              w("新的没开通就不扣款，退款照样留在钱包。", "If the new one does not start, it costs nothing and the refund stays in your wallet."),
            ]}
          </Points>
        </>
      ) : null}
      {task.error || error ? <Alert status="danger">{task.error || error}</Alert> : null}
    </Dialog>
  );
}
