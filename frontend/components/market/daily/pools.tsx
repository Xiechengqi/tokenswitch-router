"use client";

import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2, Plus } from "lucide-react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog, Empty, field, heading } from "@/components/market/token/common";
import { providerCategory, providerCategoryIdentity } from "@/lib/provider-presentation";
import type { AppLocale } from "@/lib/i18n";
import type { PublicProviderIdentity } from "@/lib/types";
import { cn } from "@/lib/utils";
import { Balance, FOOTER, TopUp, usePayment, useQuote } from "./checkout";
import { Block, DailyBuyer, card, choice, chosen, daily, Discount, Facts, label, other, Points, Stepper, sub, Tag, useClock, useDaily, useNow, useTask, useWords, Who } from "./common";
import { BuyerAccess } from "./access";
import { shareReason } from "./messages";
import { booked, charge, choices, cost, dayFee, family, HOUR, joined, missingQuota, money, nearest, nextReset, poolDeadline, poolFull, poolMinimum, poolSections, remaining, type Candidate, type Item, type Offered, type Plan, type Policy, type Pool, type Pools } from "./model";
import { SearchField, TermsFields, useRate } from "./selling";
import { DEFAULT_SHARE_RATE_MILLI } from "./spare";
import { poolShare } from "./share";
import { ShareButton } from "./share-button";
import { SellerHistory } from "./seller-record";
import { ToolLine, ToolSentence, useToolCheck } from "./tools-view";

/** A plan nobody has yet still shows the product's name and logo. */
function promised(plan: Pick<Plan, "subscriptionLevel" | "category" | "appType">, locale: AppLocale): Offered {
  const known = providerCategory({ schemaVersion: 1, category: plan.category } as PublicProviderIdentity);
  return {
    shareName: null,
    appType: plan.appType,
    providerType: plan.category,
    providerIdentity: providerCategoryIdentity(known, locale),
    subscriptionLevel: plan.subscriptionLevel,
    models: [],
    fixedModel: null,
  };
}

/** The account behind a group is not there yet, so nothing was checked with it. */
const onlyApp = ({ appType }: Pool) => ({ appType });

type Props = {
  data?: Pools;
  loading: boolean;
  error?: string;
  wanted: number;
  /** The tool picked in the shop, or "". */
  tool: string;
  shop: Item[];
  linkedPool?: string;
  dialog?: "start" | Pool;
  open: (next?: "start" | Pool) => void;
  changed: () => void;
  openMine: (subscription: string) => void;
  openSelling: () => void;
};

export function Groups({ data, loading, error, wanted, tool, shop, linkedPool, dialog, open: setDialog, changed, openMine, openSelling }: Props) {
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const w = useWords();
  const clock = useClock();
  const joining = dialog !== "start" ? dialog : undefined;
  const [invite, setInvite] = React.useState("");
  const done = (id: string) => {
    setDialog();
    setInvite(id);
    changed();
  };
  const [binding, bind] = React.useState<Pool>();
  const { linked, gone, urgent, mine, open, past } = poolSections(data?.items ?? [], linkedPool);
  const blocked = data?.blockedUntilMs;
  const sections = [
    ["linked", w("发给你的拼团", "The group you were sent"), linked],
    ["urgent", w("等你上线", "Waiting for your Share"), urgent],
    ["mine", w("我的拼团", "My groups"), mine],
    ["open", w("可以参加", "Open to join"), open],
  ] as const;
  const creator = (
    <Button size="sm" variant={data?.items.length ? "outline" : "primary"} className="h-9 shrink-0" isDisabled={rentalsPaused || !data || !!blocked} onPress={() => setDialog("start")}>
      <Plus aria-hidden className="size-4" />
      {w("发起拼团", "Start a group")}
    </Button>
  );
  const row = (pool: Pool) => <Group key={pool.id} pool={pool} wanted={wanted} tool={tool} deadline={clock.zoned(poolDeadline(pool))} fresh={invite === pool.id} join={() => setDialog(pool)} bind={() => bind(pool)} changed={changed} />;
  return (
    <div className="grid min-w-0 gap-5">
      {error ? <Alert status="danger">{error}</Alert> : null}
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-3">
        <p className={cn(sub, "max-w-2xl")}>
          {w("参团先冻结 30 天的钱，不扣款。成团后车主有 24 小时上线，上线后从下一次重置开始算 30 天。", "Joining reserves 30 days without charging. Once the target is met the seller has 24 hours; your 30 days start at the first reset after that.")}
        </p>
        {creator}
      </div>
      {blocked ? (
        <Alert status="warning">{w(`你上次成团后没有上线，${clock.at(blocked)} 之后才能再发起。`, `Your last group was not delivered. You can start another one after ${clock.at(blocked)}.`)}</Alert>
      ) : null}
      {!data && loading ? <p role="status" className="py-10 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p> : null}
      {data && gone ? (
        <p role="status" className="text-sm text-slate-700">
          {w("这个拼团已经结束。", "This group is over.")}{" "}
          <a className="font-medium underline" href="/share-market/">{w("去选购", "Visit the shop")}</a>
        </p>
      ) : data && !sections.some(([, , list]) => list.length) ? (
        <Empty>
          <p>{w("现在没有正在进行的拼团。", "No group is running right now.")}</p>
          <p className="mt-1 text-xs text-slate-600">{w("想卖订阅又怕没人买？发起一个，凑够买家再去买账号。", "Not sure anyone will buy? Start one and buy the account once enough buyers are in.")}</p>
        </Empty>
      ) : null}
      {sections.map(([key, title, list]) =>
        list.length ? (
          <section key={key} className="grid min-w-0 gap-3" aria-labelledby={"daily-pool-" + key}>
            <h3 id={"daily-pool-" + key} className={cn(heading, key === "urgent" && "text-amber-700")}>
              {title}{key !== "linked" ? <span className={cn("ml-1.5 tabular-nums", key === "urgent" ? "text-amber-600" : "text-slate-400")}>{list.length}</span> : null}
            </h3>
            <div className="grid min-w-0 gap-3 md:grid-cols-2 xl:grid-cols-3">{list.map(row)}</div>
          </section>
        ) : null,
      )}
      {past.length ? (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-pool-past">
          <h3 id="daily-pool-past" className={heading}>{w("最近结束", "Recently over")}<span className="ml-1.5 tabular-nums text-slate-400">{past.length}</span></h3>
          <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
            {past.map((pool) => <Past key={pool.id} pool={pool} openMine={openMine} openSelling={openSelling} />)}
          </ul>
        </section>
      ) : null}
      {joining ? <Join key={joining.id} pool={data?.items.find((pool) => pool.id === joining.id) ?? joining} wanted={wanted} tool={tool} hours={data?.deliverHours ?? 24} close={() => setDialog()} done={() => done(joining.id)} /> : null}
      {dialog === "start" && data && !blocked ? <Start data={data} shop={shop} close={() => setDialog()} done={done} /> : null}
      {binding ? <Bind pool={binding} close={() => bind(undefined)} done={() => { bind(undefined); changed(); openSelling(); }} /> : null}
    </div>
  );
}

const rest = (pool: Pool) => {
  // The viewer's own part is drawn in blue, so it leaves the grey ones.
  if (!joined(pool)) return pool.soldParts;
  const at = pool.soldParts.indexOf(pool.member!.dailyUsd);
  return pool.soldParts.filter((_, index) => index !== at);
};

function Record({ pool }: { pool: Pool }) {
  const w = useWords();
  const { deliveredBefore: kept, missedBefore: missed } = pool;
  if (!kept && !missed) return <>{w("车主第一次拼团", "The seller's first group")}</>;
  return (
    <>
      {w(`车主成团后按时上线 ${kept} 次`, `Delivered ${kept} groups`)}
      {missed ? <b className="font-semibold text-rose-700">{w(`，没上线 ${missed} 次`, `, failed ${missed}`)}</b> : null}
    </>
  );
}

function Group({ pool, wanted, tool, deadline, fresh, join, bind, changed }: { pool: Pool; wanted: number; tool: string; deadline: string; fresh: boolean; join: () => void; bind: () => void; changed: () => void }) {
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const w = useWords();
  const { locale } = useLocaleText();
  const now = useNow();
  const task = useTask();
  const [asking, ask] = React.useState(false);
  const reached = pool.status === "reached";
  const left = poolDeadline(pool) - now;
  const missing = missingQuota(pool);
  const full = poolFull(pool);
  const mine = joined(pool) ? pool.member! : undefined;
  const shown = mine?.dailyUsd ?? nearest(choices(pool), wanted) ?? pool.minDailyUsd;
  const price = money(cost(shown, pool.rateMilli));
  const invite = !reached && missing > 0 && (pool.own || !!mine);
  const share = !full && left > 0
    ? <ShareButton {...poolShare(pool, shown, deadline, w)} invite={invite} quiet={!invite} />
    : null;
  const prompt = fresh && invite && !!share;
  const place = React.useRef<HTMLElement>(null);
  React.useEffect(() => {
    if (prompt) place.current?.scrollIntoView({ block: "center" });
  }, [prompt]);
  const act = (action: "leave" | "cancel") =>
    task.run(async () => {
      await daily(action === "leave" ? `pools/${pool.id}/leave` : `me/pools/${pool.id}/cancel`, "POST");
      ask(false);
      changed();
    });
  return (
    <article ref={place} className={cn(card, "flex flex-col gap-4")}>
      <header className="flex min-w-0 items-start justify-between gap-3">
        <Who offered={promised(pool, locale)} tag={<Discount rate={pool.rateMilli} />}>
          <Record pool={pool} />
          {pool.own && share ? <span className="block tabular-nums">{w(`每天 $${shown}，30 天 ${price}`, `$${shown} a day, ${price} for 30 days`)}</span> : null}
        </Who>
        {reached ? <Tag tone="ok">{w("已成团", "Going ahead")}</Tag> : null}
      </header>
      <ToolLine offered={onlyApp(pool)} tool={pool.own || mine ? "" : tool} className="-mt-2 pl-12" />
      <SellerHistory record={pool.sellerRecord} profile={pool.sellerProfile} />
      <div className="grid gap-2">
        <Block total={pool.totalDailyUsd} sold={rest(pool)} mine={mine?.dailyUsd} target={pool.targetDailyUsd} />
        <p className={cn(sub, "flex flex-wrap justify-between gap-x-3 tabular-nums")}>
          <span>
            {missing && !prompt
              ? <>{w("还差 ", "Needs ")}<b className="font-semibold text-slate-900">${missing}</b>{w("/天 成团", " a day more")}</>
              : <>{w("已预订 ", "Reserved ")}<b className="font-semibold text-slate-900">${booked(pool)}</b>{w("/天", " a day")}</>}
            {w(`，${pool.soldParts.length} 人`, ` · ${pool.soldParts.length} in`)}
          </span>
          <span className={cn(left < 6 * HOUR && "font-semibold text-amber-800")}>
            {left <= 0
              ? w("正在结束", "Closing")
              : reached
                ? w(`上线倒计时 ${remaining(left, w)}`, `${remaining(left, w)} to deliver`)
                : w(`还剩 ${remaining(left, w)}`, `${remaining(left, w)} left`)}
          </span>
        </p>
      </div>
      <div className="mt-auto flex min-w-0 flex-wrap items-end justify-between gap-3">
        <p className="tabular-nums">
          <b className="block text-lg font-semibold leading-6 text-slate-900">{pool.own ? money(cost(booked(pool), pool.rateMilli)) : mine ? money(mine.amountUnits) : price}</b>
          <span className={sub}>
            {pool.own
              ? w("已预订的 30 天收入", "reserved for 30 days")
              : mine
                ? w(`已冻结 · $${shown}/天`, `reserved · $${shown} a day`)
                : w(`30 天 · $${shown}/天`, `30 days · $${shown} a day`)}
          </span>
        </p>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          {prompt ? null : share}
          {pool.own ? (
            <div className="flex gap-2">
              <Button size="sm" variant="ghost" className="h-9" onPress={() => ask(true)}>{reached ? w("放弃", "Give up") : w("取消", "Cancel")}</Button>
              {reached ? <Button size="sm" variant="primary" className="h-9 px-4" onPress={bind}>{w("上线", "Deliver")}</Button> : null}
            </div>
          ) : mine ? (
            reached ? <span className={sub}>{w("等车主上线", "Waiting for the Share")}</span> : <Button size="sm" variant="outline" className="h-9" onPress={() => ask(true)}>{w("退出", "Leave")}</Button>
          ) : pool.access ? (
            <BuyerAccess access={pool.access} targetKind="share_daily_pool" targetId={pool.id} refresh={changed} expired={left <= 0} />
          ) : pool.blockedReason ? (
            <span className={sub}>{shareReason(pool.blockedReason, w)}</span>
          ) : full ? (
            <span className={sub}>{full === "buyers_full" ? w(`已满 ${pool.maxBuyers} 人`, `Full with ${pool.maxBuyers} buyers`) : w("已订满", "Fully reserved")}</span>
          ) : (
            <Button size="sm" variant="primary" className="h-9 px-4" isDisabled={rentalsPaused || left <= 0} onPress={join}>{w("参团", "Join")}</Button>
          )}
        </div>
      </div>
      {prompt ? (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 pt-3">
          <span className="text-sm text-slate-700">{w(`发给朋友，还差 $${missing}/天 成团`, `Send it to friends: $${missing} a day to go`)}</span>
          {share}
        </div>
      ) : null}
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
      <ConfirmAlertDialog
        open={asking}
        busy={task.busy}
        title={pool.own ? (reached ? w("放弃这次拼团？", "Give up this group?") : w("取消这次拼团？", "Cancel this group?")) : w("退出拼团？", "Leave the group?")}
        description={
          !pool.own
            ? w(`冻结的 ${money(mine?.amountUnits ?? 0)} 立即回到可用余额。`, `The reserved ${money(mine?.amountUnits ?? 0)} is available again at once.`)
            : reached
              ? w("买家的钱会立即全部解冻。这会记为一次“成团后没上线”，别人都能看到，并且 7 天内不能再发起拼团。", "All buyers get their money back at once. It counts as a group you did not deliver, everyone can see that, and you cannot start another one for 7 days.")
              : w(`${pool.soldParts.length} 个买家的钱会立即全部解冻。还没成团，不影响你的记录。`, `${pool.soldParts.length} buyers get their money back at once. The target is not met yet, so your record stays clean.`)
        }
        confirmLabel={pool.own ? (reached ? w("放弃", "Give up") : w("取消拼团", "Cancel the group")) : w("退出", "Leave")}
        cancelLabel={w("再想想", "Keep it")}
        onConfirm={() => void act(pool.own ? "cancel" : "leave")}
        onOpenChange={ask}
      />
    </article>
  );
}

function Past({ pool, openMine, openSelling }: { pool: Pool; openMine: (id: string) => void; openSelling: () => void }) {
  const w = useWords();
  const clock = useClock();
  const { locale } = useLocaleText();
  const bound = pool.status === "bound";
  const why = {
    target_missed: w("到时间没凑够，钱已全部解冻", "The target was missed; all money was released"),
    cancelled: w("车主取消了，钱已全部解冻", "The seller cancelled; all money was released"),
    gave_up: w("成团后车主放弃了，钱已全部解冻", "The seller gave up; all money was released"),
    not_delivered: w("车主没有按时上线，钱已全部解冻", "The seller did not deliver in time; all money was released"),
  };
  const subscription = pool.member?.subscriptionId;
  return (
    <li className="flex min-w-0 flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-4 py-3 last:border-b-0 sm:px-5">
      <Who offered={promised(pool, locale)} tag={<Tag tone={bound ? "ok" : "idle"}>{bound ? w("已上线", "Delivered") : w("没成功", "Did not happen")}</Tag>}>
        {pool.endedMs ? clock.at(pool.endedMs) + " · " : ""}
        {bound ? (pool.own ? w(`${pool.soldParts.length} 个买家，$${booked(pool)}/天`, `${pool.soldParts.length} buyers, $${booked(pool)} a day`) : w("已转为正式订阅", "Now a regular subscription")) : pool.endReason ? why[pool.endReason] : null}
      </Who>
      {bound && (pool.own || subscription) ? (
        <Button size="sm" variant="outline" className="h-9" onPress={() => (pool.own ? openSelling() : openMine(subscription!))}>{pool.own ? w("查看挂售", "Open the listing") : w("查看订阅", "Open it")}</Button>
      ) : null}
    </li>
  );
}

function Join({ pool, wanted, tool, hours, close, done }: { pool: Pool; wanted: number; tool: string; hours: number; close: () => void; done: () => void }) {
  const w = useWords();
  const clock = useClock();
  const { locale } = useLocaleText();
  const options = choices(pool);
  const [amount, setAmount] = React.useState(() => nearest(options, wanted) ?? wanted);
  const { quote, error, again } = useQuote(`pools/${pool.id}/quotes`, { dailyUsd: amount });
  const pay = usePayment(quote, again);
  const task = useTask();
  const check = useToolCheck(onlyApp(pool), tool, "join");
  const request = React.useRef({ amount: 0, key: "" });
  const offered = promised(pool, locale);
  const title = w(`参团 ${offered.subscriptionLevel}`, `Join ${offered.subscriptionLevel}`);
  const total = cost(amount, pool.rateMilli);
  const missing = Math.max(0, pool.targetDailyUsd - booked(pool) - amount);
  if (pay.topup && quote)
    return (
      <Dialog title={title} close={close} footer={<Button variant="outline" className={FOOTER} onPress={pay.closeTopup}>{w("返回", "Back")}</Button>}>
        <TopUp quote={quote} purpose={w(`参团还差 ${charge(pay.short)}`, `Joining is ${charge(pay.short)} short`)} onFunded={pay.funded} />
      </Dialog>
    );
  const go = () =>
    task.run(async () => {
      if (request.current.amount !== amount) request.current = { amount, key: crypto.randomUUID() };
      try {
        await daily(`pools/${pool.id}/join`, "POST", { dailyUsd: amount, requestKey: request.current.key });
      } catch (reason) {
        again();
        throw reason;
      }
      pay.changed();
      done();
    });
  return (
    <Dialog
      title={title}
      close={close}
      footer={check.footer(
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("取消", "Cancel")}</Button>
          {pay.short > 0n ? (
            <Button variant="primary" className={FOOTER} isDisabled={check.held} onPress={pay.openTopup}>{w(`充值 ${charge(pay.short)}`, `Add ${charge(pay.short)}`)}</Button>
          ) : (
            <Button variant="primary" className={FOOTER} isDisabled={!quote || task.busy || check.held} onPress={() => void go()}>
              {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
              {w(`冻结 ${money(total)} 参团`, `Reserve ${money(total)} and join`)}
            </Button>
          )}
        </>,
      )}
    >
      <ToolSentence offered={onlyApp(pool)} />
      <SellerHistory record={quote?.sellerRecord ?? pool.sellerRecord} profile={pool.sellerProfile} />
      {!pool.own && <SellerRequestNotice />}
      <div className="grid gap-3">
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
          <p className={label}>{w("每日额度", "Daily quota")}</p>
          <Stepper id="daily-join" size="sm" name={w("每日额度，美元", "Daily quota in dollars")} value={amount} options={options} onChange={setAmount} />
        </div>
        <Block total={pool.totalDailyUsd} sold={pool.soldParts} mine={amount} target={pool.targetDailyUsd} />
        <p className={cn(sub, "tabular-nums")}>
          {pool.status === "reached"
            ? w("已经成团，等车主上线。现在参团后不能退出。", "The target is met. If you join now you cannot leave while the seller gets ready.")
            : missing
              ? w(`加上你还差 $${missing}/天 成团，${clock.at(pool.closesMs)} 截止。`, `With you it still needs $${missing} a day, by ${clock.at(pool.closesMs)}.`)
              : w("加上你就成团了，之后不能退出。", "You complete the group. After that nobody can leave.")}
        </p>
      </div>
      <div className="grid gap-2 rounded-lg bg-slate-50 px-4 py-3">
        <Facts
          rows={[
            [`$${amount}${w("/天", "/day")}`, money(dayFee(amount, pool.rateMilli)) + w("/天", "/day")],
            [<span key="t" className="font-semibold text-slate-900">{w("30 天，先冻结", "30 days, reserved")}</span>, <b key="v" className="text-xl font-semibold">{money(total)}</b>],
          ]}
        />
        <Balance quote={quote} amount={total} />
      </div>
      <Points>
        {[
          w("联网搜索要等车主上线后才能确定。不含生图。", "Web search depends on the Share the seller delivers. No image generation."),
          w("成团前随时可以退出，钱立即解冻。", "Leave any time before the target is met; your money is free at once."),
          w(`成团后车主有 ${hours} 小时上线。没上线就全额解冻，不收手续费。`, `The seller then has ${hours} hours. Without a Share everything is released, free of charge.`),
          w("平台会核对档位，上线的必须就是这个订阅。", "The platform checks that the Share really runs on this subscription."),
          w("上线后从下一次重置开始算 30 天，之后和普通订阅一样。", "Your 30 days start at the next reset after it arrives; from then on it is a regular subscription."),
        ]}
      </Points>
      {task.error || error ? <Alert status="danger">{task.error || error}</Alert> : null}
    </Dialog>
  );
}

function Start({ data, shop, close, done }: { data: Pools; shop: Item[]; close: () => void; done: (id: string) => void }) {
  const { rentalsPaused } = React.useContext(DailyBuyer);
  const w = useWords();
  const { locale } = useLocaleText();
  const task = useTask();
  const policy: Policy = data.policy;
  const [planId, setPlan] = React.useState(data.plans[0].id);
  const plan = data.plans.find((candidate) => candidate.id === planId) ?? data.plans[0];
  const offered = promised(plan, locale);
  const [terms, setTerms] = React.useState({ totalDailyUsd: 300, minDailyUsd: Math.max(30, policy.minDailyUsd), trialEnabled: true });
  const [target, setTarget] = React.useState(150);
  const [days, setDays] = React.useState(3);
  const rate = useRate(DEFAULT_SHARE_RATE_MILLI);
  const { totalDailyUsd: total, minDailyUsd: min } = terms;
  const goal = Math.min(total, Math.max(min, target));
  const least = poolMinimum(goal, policy.maxBuyers);
  const peers = shop.filter((item) => !item.own && item.burnMilli == null && family(item) === family(offered)).map((item) => item.rateMilli);
  const go = () =>
    task.run(async () => {
      if (rate.rate === null) return;
      const pool = await daily<Pool>("me/pools", "POST", { plan: plan.id, terms: { ...terms, rateMilli: rate.rate }, targetDailyUsd: goal, closeInDays: days });
      done(pool.id);
    });
  return (
    <Dialog
      title={w("发起拼团", "Start a group")}
      subtitle={w("先凑买家，成团后再去买账号", "Find buyers first, buy the account afterwards")}
      close={close}
      footer={
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("取消", "Cancel")}</Button>
          <Button variant="primary" className={FOOTER} isDisabled={rentalsPaused || task.busy || rate.rate === null || min < least} onPress={() => void go()}>
            {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
            {w("发起", "Start")}
          </Button>
        </>
      }
    >
      <div className="grid gap-2">
        <label htmlFor="daily-pool-plan" className={label}>{w("准备买哪个订阅", "Which subscription will you buy")}</label>
        <select id="daily-pool-plan" className={cn(field, "h-10 w-full pr-8")} value={plan.id} onChange={(event) => setPlan(event.target.value)}>
          {data.plans.map((candidate) => <option key={candidate.id} value={candidate.id}>{candidate.subscriptionLevel}</option>)}
        </select>
        <p className={sub}>{w("上线时系统会核对档位，买错了不能上线。", "The tier is checked when you deliver; another one is not accepted.")}</p>
      </div>
      <TermsFields prefix="daily-pool" terms={terms} change={setTerms} rate={rate} policy={policy} peers={peers} />
      <div className="flex flex-wrap gap-x-6 gap-y-4">
        <div className="grid gap-2">
          <span className={label}>{w("卖到多少就成团", "Go ahead at")}</span>
          <Stepper size="sm" id="daily-pool-target" name={w("成团额度，美元", "Target in dollars")} value={goal} min={min} max={total} onChange={setTarget} />
        </div>
        <div className="grid gap-2">
          <span className={label}>{w("最多等几天", "Wait at most")}</span>
          <div role="group" aria-label={w("最多等几天", "Wait at most")} className="flex gap-1">
            {[1, 3, data.maxCloseDays].map((value) => (
              <button key={value} type="button" aria-pressed={days === value} className={cn(choice, days === value ? chosen : other)} onClick={() => setDays(value)}>{w(`${value} 天`, value === 1 ? "1 day" : `${value} days`)}</button>
            ))}
          </div>
        </div>
      </div>
      {min < least ? (
        <Alert status="warning">
          {w(`最多 ${policy.maxBuyers} 个买家，每人最少 $${min} 可能人满了还没成团。最低购买至少改成 $${least}，或把成团额度降到 $${min * policy.maxBuyers} 以下。`, `At $${min} each, ${policy.maxBuyers} buyers might still miss the target. Raise the smallest purchase to $${least} or lower the target to $${min * policy.maxBuyers}.`)}
        </Alert>
      ) : rate.rate !== null ? (
        <div className="rounded-lg bg-slate-50 px-4 py-3">
          <Facts
            rows={[
              [w(`成团时至少卖出 $${goal}/天`, `At the target of $${goal} a day`), money(cost(goal, rate.rate)) + w("/30 天", " for 30 days")],
              [w(`全部卖出 $${total}/天`, `All $${total} a day sold`), money(cost(total, rate.rate)) + w("/30 天", " for 30 days")],
            ]}
          />
        </div>
      ) : null}
      <Points>
        {[
          w(`成团后 ${data.deliverHours} 小时内要上线对应的 Share。没上线会公开记一次，7 天内不能再发起。`, `Deliver within ${data.deliverHours} hours once the target is met. If you do not, it is shown on your groups and you cannot start another one for 7 days.`),
          w("买账号的钱要你自己先付。买家的钱上线后按天结算，每天的收入 7 天后到账。", "You pay for the account yourself. Income is settled day by day after you deliver and paid 7 days later."),
          w("发起后条件不能改，成团前可以取消。", "The terms are fixed once started. You can cancel until the target is met."),
        ]}
      </Points>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}

function Bind({ pool, close, done }: { pool: Pool; close: () => void; done: () => void }) {
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  const task = useTask();
  // Somebody setting the account up right now sees it appear.
  const { data, error } = useDaily<{ items: Candidate[] }>("me/candidates", 0, 10_000);
  const fitting = (data?.items ?? []).filter((share) => share.plan === pool.plan && !share.offerId);
  const [picked, pick] = React.useState("");
  const share = fitting.find((candidate) => candidate.shareId === picked) ?? fitting.find((candidate) => !candidate.blockedReason && !candidate.currentIssue) ?? fitting[0];
  const issue = share?.blockedReason ?? share?.currentIssue;
  const [search, setSearch] = React.useState(true);
  const allowWebSearch = !!share?.webSearch?.pricePicos && search;
  const go = () =>
    task.run(async () => {
      await daily(`me/pools/${pool.id}/bind`, "POST", { shareId: share!.shareId, allowWebSearch });
      done();
    });
  return (
    <Dialog
      title={w(`上线 ${pool.subscriptionLevel}`, `Deliver ${pool.subscriptionLevel}`)}
      subtitle={pool.bindByMs ? w(`${clock.at(pool.bindByMs)} 前完成`, `Before ${clock.at(pool.bindByMs)}`) : null}
      close={close}
      footer={
        <>
          <Button variant="ghost" className={FOOTER} onPress={close}>{w("稍后", "Later")}</Button>
          <Button variant="primary" className={FOOTER} isDisabled={!share || !!issue || task.busy} onPress={() => void go()}>
            {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
            {w(`上线给 ${pool.soldParts.length} 个买家`, `Deliver to ${pool.soldParts.length} buyers`)}
          </Button>
        </>
      }
    >
      {!data && !error ? (
        <p role="status" className="py-6 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p>
      ) : fitting.length ? (
        <fieldset className="grid min-w-0 gap-2">
          <legend className={cn(label, "mb-2")}>{w("用哪个 Share", "Which Share")}</legend>
          {fitting.map((candidate) => (
            <label
              key={candidate.shareId}
              className={cn(
                "flex min-w-0 cursor-pointer items-center rounded-lg border px-3 py-2.5 has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-inset has-[:focus-visible]:ring-ring",
                candidate === share ? "border-sky-300 bg-sky-50" : "border-input bg-white hover:border-slate-400",
              )}
            >
              <input type="radio" name="daily-pool-share" className="sr-only" checked={candidate === share} onChange={() => { pick(candidate.shareId); setSearch(true); }} />
              <Who offered={candidate}>
                {candidate.shareName}
                {candidate.blockedReason || candidate.currentIssue ? <span className="text-amber-800"> · {shareReason(candidate.blockedReason ?? candidate.currentIssue, w)}</span> : null}
              </Who>
            </label>
          ))}
        </fieldset>
      ) : data ? (
        <Empty>
          <p>{w(`你还没有空闲的 ${pool.subscriptionLevel} Share。`, `You have no free ${pool.subscriptionLevel} Share yet.`)}</p>
          <p className="mt-1 text-xs text-slate-600">{w("在 Client 上登录这个账号，再建一个 Share，它会自动出现在这里。", "Sign in to the account on your Client and create a Share; it appears here by itself.")}</p>
        </Empty>
      ) : null}
      {share ? <SearchField support={share.webSearch} whole={false} checked={allowWebSearch} change={setSearch} /> : null}
      <Points>
        {[
          w(`买家从 ${clock.at(nextReset(now))} 起使用，那时才扣款。Client 到时要在线。`, `Buyers start, and are charged, at ${clock.at(nextReset(now))}. Keep your Client online then.`),
          w(`它会按拼团的条件挂售：每天 $${pool.totalDailyUsd}，已订 $${booked(pool)}，剩下的继续卖。`, `It goes on sale on the group's terms: $${pool.totalDailyUsd} a day, $${booked(pool)} reserved, the rest open to anyone.`),
        ]}
      </Points>
      {task.error || error ? <Alert status="danger">{task.error || error}</Alert> : null}
    </Dialog>
  );
}
