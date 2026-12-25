"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Loader2, Plus } from "lucide-react";
import { ConfirmAlertDialog } from "@/components/common/confirm-alert-dialog";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { Dialog, Empty, field, heading } from "@/components/market/token/common";
import { getCommissionPolicy } from "@/lib/wallet-policy-api";
import { cn } from "@/lib/utils";
import { Block, card, daily, Discount, discountText, label, Stepper, sub, Tag, useClock, useDaily, useNow, useTask, useWords, Who } from "./common";
import { shareReason } from "./messages";
import { cost, DAY, dayFee, family, HOUR, money, parallel, percent, planName, type Candidate, type Capacity, type Item, type Offer, type Policy, type Subscription, type Terms } from "./model";

/** "0.3 折" is 30 thousandths of the official price. */
export function useRate(initial: number) {
  // One 折 is ten percent, so each language types its own unit.
  const scale = useLocaleText().locale === "zh-CN" ? 100 : 10;
  const [text, setText] = React.useState(String(initial / scale));
  const value = Math.round(Number(text) * scale);
  const valid = /^\d{1,3}(\.\d{0,2})?$/.test(text) && Math.abs(value - Number(text) * scale) < 0.001 && value >= 1 && value <= 1000;
  return { text, setText, rate: valid ? value : null };
}

export function TermsFields({
  prefix,
  terms,
  change,
  rate,
  policy,
  peers,
  capacity,
}: {
  prefix: string;
  terms: Omit<Terms, "rateMilli">;
  change: (terms: Omit<Terms, "rateMilli">) => void;
  rate: ReturnType<typeof useRate>;
  policy: Policy;
  peers: number[];
  capacity?: Capacity | null;
}) {
  const w = useWords();
  const { totalDailyUsd: total, minDailyUsd: min } = terms;
  return (
    <>
      <div className="flex flex-wrap gap-x-6 gap-y-4">
        <div className="grid gap-2">
          <span className={label}>{w("每天一共卖多少", "Sell per day in total")}</span>
          <Stepper size="sm" id={prefix + "-total"} name={w("每日总额度，美元", "Daily total in dollars")} value={total} min={min} onChange={(value) => change({ ...terms, totalDailyUsd: value })} />
        </div>
        <div className="grid gap-2">
          <span className={label}>{w("每人最少买多少", "Smallest purchase")}</span>
          <Stepper size="sm" id={prefix + "-min"} name={w("最低购买额度，美元", "Smallest purchase in dollars")} value={min} min={policy.minDailyUsd} max={total} onChange={(value) => change({ ...terms, minDailyUsd: value })} />
        </div>
      </div>
      {capacity ? (
        <p className={cn(sub, "tabular-nums")}>
          {w("参考：这个账号每天大约有 ", "For reference: this account can serve about ")}
          <b className="font-semibold text-slate-900">${capacity.dailyUsd.toLocaleString("en-US")}</b>
          {w(
            ` 额度。按本期 ${capacity.windowDays} 天已用 ${percent(capacity.usedMilli)}、经过你 Client 的用量推算；别处也在用这个账号的话，实际会更多。`,
            ` a day, judging by what your Client used of the current ${capacity.windowDays} days (${percent(capacity.usedMilli)}). If the account is also used elsewhere, it has more.`,
          )}
        </p>
      ) : null}
      <div className="grid gap-2">
        <label htmlFor={prefix + "-rate"} className={label}>{w("按官方价几折卖", "Share of the official price")}</label>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="inline-flex items-center gap-2 text-sm text-slate-700">
            <input
              id={prefix + "-rate"}
              className={cn(field, "h-10 w-24 text-base tabular-nums")}
              inputMode="decimal"
              autoComplete="off"
              aria-invalid={rate.rate === null}
              aria-describedby={prefix + "-rate-hint"}
              value={rate.text}
              onChange={(event) => rate.setText(event.target.value.replace("。", ".").replace(/[^\d.]/g, ""))}
            />
            {w("折", "%")}
          </span>
          <span id={prefix + "-rate-hint"} className={cn(sub, "tabular-nums", rate.rate === null && "text-rose-700")}>
            {rate.rate === null
              ? w("填 0.01 到 10 之间", "Between 0.1 and 100")
              : w(`$1 额度收 ${money(dayFee(1, rate.rate))}，$30/天 是 ${money(cost(30, rate.rate))}/30 天`, `$1 of quota costs ${money(dayFee(1, rate.rate))}; $30 a day is ${money(cost(30, rate.rate))} for 30 days`)}
          </span>
        </div>
        {rate.rate !== null ? <Peers rate={rate.rate} peers={peers} /> : null}
      </div>
      <label className="flex min-h-9 w-fit cursor-pointer items-center gap-2.5 text-sm text-slate-800">
        <input type="checkbox" className="size-4 accent-sky-700" checked={terms.trialEnabled} onChange={(event) => change({ ...terms, trialEnabled: event.target.checked })} />
        {w(`允许每人免费试用一次（$${policy.trialUsdMicros / 1_000_000}，${policy.trialHours} 小时）`, `One free trial per buyer ($${policy.trialUsdMicros / 1_000_000}, ${policy.trialHours} hours)`)}
      </label>
    </>
  );
}

/** Where this price stands among the same kind of subscription. */
function Peers({ rate, peers }: { rate: number; peers: number[] }) {
  const w = useWords();
  if (!peers.length) return <p className={sub}>{w("目前没有同类在售。", "Nothing of this kind is on sale yet.")}</p>;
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
      <p className={cn(sub, "tabular-nums")}>{w(`同类 ${peers.length} 个在售，你的价格从低到高排第 ${rank}。`, `${peers.length} of this kind on sale; yours is number ${rank} from the lowest.`)}</p>
    </div>
  );
}

export function Selling({ shop, focus, changed, startGroup, legacy }: { shop: Item[]; focus?: string; changed: () => void; startGroup: () => void; legacy?: React.ReactNode }) {
  const w = useWords();
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const shares = useDaily<{ policy: Policy; items: Candidate[] }>("me/candidates", version, 60_000);
  const offers = useDaily<{ items: Offer[] }>("me/offers", version, 20_000);
  const refresh = () => {
    bump();
    changed();
  };
  const mine = offers.data?.items ?? [];
  const open = mine.filter((offer) => offer.status !== "closed");
  // A closed listing still matters while somebody is using what they paid for.
  const closed = mine.filter((offer) => offer.status === "closed" && offer.buyers > 0);
  const free = (shares.data?.items ?? []).filter((share) => !share.offerId);
  const error = shares.error || offers.error;
  // The form is the page until something is on sale, one button afterwards.
  const [adding, add] = React.useState(!!focus);
  const form = !!shares.data && !!free.length && !!offers.data && (adding || !open.length);
  return (
    <div className="grid min-w-0 gap-5">
      {error ? <Alert status="danger">{error}</Alert> : null}
      {!shares.data && shares.loading ? (
        <p role="status" className="py-10 text-center text-sm text-slate-600">{w("正在加载…", "Loading…")}</p>
      ) : shares.data && !shares.data.items.length ? (
        <Empty>
          <p>{w("你还没有 Share。先在自己的 Client 上建一个，它会出现在这里。", "You have no Shares yet. Create one on your Client and it appears here.")}</p>
        </Empty>
      ) : shares.data && form ? (
        <Create key={focus ?? ""} shares={free} policy={shares.data.policy} shop={shop} focus={focus} cancel={open.length ? () => add(false) : undefined} done={() => { add(false); refresh(); }} />
      ) : null}
      {[
        ["on", w("挂售中", "On sale"), open] as const,
        ["off", w("已下架，还有买家", "Closed, still used"), closed] as const,
      ].map(([key, title, list]) =>
        list.length ? (
          <section key={key} className="grid min-w-0 gap-3" aria-labelledby={"daily-" + key}>
            <div className="flex min-h-9 flex-wrap items-center justify-between gap-2">
              <h3 id={"daily-" + key} className={heading}>{title}<span className="ml-1.5 tabular-nums text-slate-400">{list.length}</span></h3>
              {key === "on" && free.length && !form ? (
                <Button size="sm" variant="outline" className="h-9" onPress={() => add(true)}><Plus aria-hidden className="size-4" />{w("挂售另一个 Share", "Sell another Share")}</Button>
              ) : null}
            </div>
            {list.map((offer) => <Listing key={offer.id} offer={offer} policy={shares.data?.policy} shop={shop} changed={refresh} />)}
          </section>
        ) : null,
      )}
      {shares.data ? (
        <p className="flex flex-wrap items-center gap-x-3 gap-y-2 border-t border-slate-200 pt-4 text-xs leading-5 text-slate-600">
          {w("还没有账号？可以先发起拼团，凑够买家再去买。", "No account yet? Start a group and buy one once enough buyers have joined.")}
          <Button size="sm" variant="outline" className="h-9" onPress={startGroup}>{w("发起拼团", "Start a group")}</Button>
        </p>
      ) : null}
      {legacy}
    </div>
  );
}

function Create({ shares, policy, shop, focus, cancel, done }: { shares: Candidate[]; policy: Policy; shop: Item[]; focus?: string; cancel?: () => void; done: () => void }) {
  const w = useWords();
  const task = useTask();
  const sellable = shares.filter((share) => !share.blockedReason);
  const [chosenShare, choose] = React.useState(() => shares.find((share) => share.shareId === focus)?.shareId ?? sellable[0]?.shareId ?? shares[0].shareId);
  const share = shares.find((candidate) => candidate.shareId === chosenShare) ?? shares[0];
  const [terms, setTerms] = React.useState({ totalDailyUsd: 300, minDailyUsd: Math.max(15, policy.minDailyUsd), trialEnabled: true });
  const rate = useRate(50);
  const peers = shop.filter((item) => !item.own && family(item) === family(share)).map((item) => item.rateMilli);
  const [bps, setBps] = React.useState<number>();
  React.useEffect(() => {
    let active = true;
    void getCommissionPolicy().then((found) => active && setBps(found.current.rateBps)).catch(() => undefined);
    return () => {
      active = false;
    };
  }, []);
  const { totalDailyUsd: total, minDailyUsd: min } = terms;
  const places = Math.floor(total / min);
  const buyers = Math.min(policy.maxBuyers, places);
  const full = rate.rate === null ? null : cost(total, rate.rate);
  const fee = full !== null && bps !== undefined ? (full * BigInt(bps)) / 10_000n : null;
  const seen = Math.max(30, min);
  const list = () =>
    task.run(async () => {
      if (rate.rate === null) return;
      await daily("me/offers", "POST", { shareId: share.shareId, terms: { ...terms, rateMilli: rate.rate } });
      done();
    });
  return (
    <div className="grid min-w-0 items-start gap-4 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)]">
      <section className={cn(card, "grid gap-5")} aria-labelledby="daily-create">
        <h2 id="daily-create" className="text-base font-semibold text-slate-900">{w("挂售一块额度", "Sell a block of quota")}</h2>
        <div className="grid gap-2">
          <label htmlFor="daily-share" className={label}>{w("用哪个 Share", "Which Share")}</label>
          <select id="daily-share" className={cn(field, "h-10 w-full pr-8")} value={share.shareId} onChange={(event) => choose(event.target.value)}>
            {shares.map((candidate) => (
              <option key={candidate.shareId} value={candidate.shareId}>
                {planName(candidate)}（{candidate.shareName}）{candidate.blockedReason ? w(" · 暂不能卖", " · not sellable") : ""}
              </option>
            ))}
          </select>
          {share.blockedReason ? (
            <p role="status" className="text-xs leading-5 text-amber-800">{shareReason(share.blockedReason, w)}</p>
          ) : (
            <p className={cn(sub, "[overflow-wrap:anywhere]")}>
              {share.pricedModels.length
                ? w("买家能用：", "Buyers can use: ") + share.pricedModels.join(w("、", ", "))
                : w("模型跟随上游；没有平台价格的模型买家用不了。", "Models follow the upstream account; those without a platform price are not available.")}
              {share.currentIssue ? <span className="text-amber-800"> {w("现在", "Right now: ")}{shareReason(share.currentIssue, w)}</span> : null}
            </p>
          )}
        </div>
        <TermsFields prefix="daily-new" terms={terms} change={setTerms} rate={rate} policy={policy} peers={peers} capacity={share.capacity} />
        <p className={sub}>{w("上架后任何人都能直接买。额度不够时，系统会自动给买家退款，从你这天的收入里扣。", "Anyone can buy it right away. If the quota runs short, buyers are refunded automatically out of that day's income.")}</p>
        {task.error ? <Alert status="danger">{task.error}</Alert> : null}
        <div className="flex gap-2">
          <Button variant="primary" className="min-h-11 flex-1" isDisabled={task.busy || rate.rate === null || !!share.blockedReason} onPress={() => void list()}>
            {task.busy ? <Loader2 aria-hidden className="size-4 animate-spin motion-reduce:animate-none" /> : null}
            {w("上架", "Put on sale")}
          </Button>
          {cancel ? <Button variant="ghost" className="min-h-11 px-5" onPress={cancel}>{w("取消", "Cancel")}</Button> : null}
        </div>
      </section>
      <section className={cn(card, "grid gap-4")} aria-labelledby="daily-preview">
        <h2 id="daily-preview" className="text-base font-semibold text-slate-900">{w("卖出后是什么样", "What it looks like when sold")}</h2>
        <div className="grid gap-1.5">
          <Block big total={total} sold={Array<number>(buyers).fill(total / buyers)} />
          <p className={cn(sub, "flex flex-wrap justify-between gap-x-4 tabular-nums")}>
            <span>{w(`最多 ${buyers} 个买家，平均每人 $${Math.round(total / buyers)}/天`, `Up to ${buyers} buyers, $${Math.round(total / buyers)} a day each`)}{places > policy.maxBuyers ? w(`。一个 Share 上限 ${policy.maxBuyers} 人`, `; ${policy.maxBuyers} is the limit per Share`) : ""}</span>
            <span>{w(`每天共 $${total}`, `$${total} a day`)}</span>
          </p>
        </div>
        <dl className="grid grid-cols-3 gap-3 tabular-nums">
          {(
            [
              [w("全部卖出，30 天", "All sold, 30 days"), full === null ? "—" : money(full)],
              [w("平台佣金", "Platform fee") + (bps === undefined ? "" : ` ${bps / 100}%`), fee === null ? "—" : money(-fee)],
              [w("到手", "You get"), full === null || fee === null ? "—" : money(full - fee)],
            ] as const
          ).map(([name, value]) => (
            <div key={name} className="min-w-0">
              <dt className={sub}>{name}</dt>
              <dd className="text-lg font-semibold text-slate-900 [overflow-wrap:anywhere]">{value}</dd>
            </div>
          ))}
        </dl>
        <p className={sub}>{w("每天结算一次，结算 7 天后进钱包。", "Settled every day and paid to your wallet 7 days later.")}</p>
        <div className="grid gap-2">
          <h3 className="text-xs font-semibold text-slate-600">{w(`买家选 $${seen}/天 时看到的价格`, `What a buyer of $${seen} a day sees`)}</h3>
          <div className="flex min-w-0 items-center justify-between gap-3 rounded-lg border border-slate-300 px-4 py-3">
            <Who offered={share} tag={rate.rate === null ? null : <Discount rate={rate.rate} />} />
            <p className="shrink-0 text-right tabular-nums">
              <b className="block text-lg font-semibold text-slate-900">{rate.rate === null ? "—" : money(cost(seen, rate.rate))}</b>
              <span className={sub}>{w("30 天", "30 days")} · {w(`${parallel(seen, policy.maxParallel)} 个同时请求`, `${parallel(seen, policy.maxParallel)} at once`)}</span>
            </p>
          </div>
        </div>
      </section>
    </div>
  );
}

function Listing({ offer, policy, shop, changed }: { offer: Offer; policy?: Policy; shop: Item[]; changed: () => void }) {
  const w = useWords();
  const clock = useClock();
  const now = useNow();
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const { data } = useDaily<Offer>("me/offers/" + offer.id, version + offer.revision + offer.soldDailyUsd, 60_000);
  const [editing, edit] = React.useState(false);
  const [closing, close] = React.useState(false);
  const [declining, decline] = React.useState<Subscription>();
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
  const buyers = (data?.subscriptions ?? []).filter((s) => s.kind === "paid" && s.status !== "ended");
  const trials = (data?.subscriptions ?? []).filter((s) => s.kind === "trial" && s.status === "active").length;
  const decide = (s: Subscription, declined: boolean) =>
    task.run(async () => {
      await daily(`me/subscriptions/${s.id}/decline-renewal`, "PUT", { declined });
      decline(undefined);
      refresh();
    });
  return (
    <article className={card}>
      <header className="flex flex-wrap items-center justify-between gap-3">
        <Who
          offered={offer}
          tag={
            offer.status === "closed" ? <Tag tone="idle">{w("已下架", "Closed")}</Tag>
              : offer.status === "paused" ? <Tag tone="warn">{w("已暂停", "Paused")}</Tag>
                : offer.outage ? <Tag tone="danger">{w("中断中", "Down")}</Tag> : <Tag tone="ok">{w("在售", "On sale")}</Tag>
          }
        >
          {offer.shareName} · {discountText(offer.rateMilli, w)} · {w(`最低 $${offer.minDailyUsd}/天`, `from $${offer.minDailyUsd} a day`)}
          {offer.uptimeMilli === null ? null : ` · ${w("近 7 天可用", "7-day uptime")} ${percent(offer.uptimeMilli)}`}
        </Who>
        {offer.status === "closed" ? null : (
          <div className="flex flex-wrap gap-2">
            <Button size="sm" variant="outline" className="h-9" isDisabled={!policy} onPress={() => edit(true)}>{w("修改", "Edit")}</Button>
            <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={() => void set(offer.status === "paused" ? "resume" : "pause")}>
              {offer.status === "paused" ? w("恢复销售", "Resume") : w("暂停销售", "Pause")}
            </Button>
            <Button size="sm" variant="ghost" className="h-9" onPress={() => close(true)}>{w("下架", "Close")}</Button>
          </div>
        )}
      </header>
      <div className="mt-4 grid gap-1.5">
        <Block big total={Math.max(offer.totalDailyUsd, offer.soldDailyUsd)} sold={offer.soldParts} />
        <p className={cn(sub, "flex flex-wrap justify-between gap-x-4 tabular-nums")}>
          <span>{w("已售 ", "Sold ")}<b className="font-semibold text-slate-900">${offer.soldDailyUsd}</b>{w(`/天，${offer.buyers} 个买家`, ` a day to ${offer.buyers} buyers`)}{trials ? w(`，${trials} 人试用中`, `, ${trials} trying`) : ""}</span>
          <span>{w(`还能卖 $${offer.availableDailyUsd}/天`, `$${offer.availableDailyUsd} a day left`)}</span>
        </p>
      </div>
      <dl className="mt-4 grid grid-cols-3 gap-3 border-t border-slate-200 pt-3 tabular-nums">
        {(
          [
            [w("待进钱包", "On its way"), offer.escrowUnits],
            [w("已进钱包", "Paid out"), offer.creditedUnits],
            [w("退给买家", "Refunded"), offer.refundedUnits],
          ] as const
        ).map(([name, value]) => (
          <div key={name}><dt className={sub}>{name}</dt><dd className="text-sm font-semibold text-slate-900">{money(value)}</dd></div>
        ))}
      </dl>
      {buyers.length ? (
        <div className="mt-4 overflow-x-auto">
          <table className="w-full min-w-[40rem] text-left text-sm tabular-nums">
            <thead className="border-b border-slate-200 text-xs text-slate-600">
              <tr>
                {[w("买家", "Buyer"), w("本期", "Now"), w("下期", "Next"), w("到期", "Ends"), w("本期已退款", "Refunded"), ""].map((name, index) => (
                  <th key={index} className={cn("py-2 pr-4 font-normal", [1, 2, 3, 4].includes(index) && "text-right")}>{name}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {buyers.map((s) => {
                const late = !s.periodEndMs || s.periodEndMs - now < 72 * HOUR;
                return (
                  <tr key={s.id} className="border-b border-slate-200 last:border-b-0">
                    <td className="max-w-56 truncate py-2.5 pr-4" title={s.buyerEmail}>{s.buyerEmail}</td>
                    <td className="py-2.5 pr-4 text-right">
                      {s.status === "pending" ? (s.pending?.scheduled ? w(`${clock.day(s.pending.firstDay * DAY)}起 $${s.pending.dailyUsd}/天`, `$${s.pending.dailyUsd} a day from ${clock.day(s.pending.firstDay * DAY)}`) : w("开通中", "Starting")) : s.status === "renewing" ? w("等待续订", "Waiting") : s.status === "closing" ? w("正在结束", "Ending") : `$${s.currentDailyUsd}${w("/天", "/day")}`}
                    </td>
                    <td className="py-2.5 pr-4 text-right">
                      {s.status === "pending" ? "—" : s.nextDailyUsd === 0 || s.renewal?.declined || s.status === "closing" ? w("不续订", "Ends") : `$${s.nextDailyUsd}${w("/天", "/day")}`}
                    </td>
                    <td className="whitespace-nowrap py-2.5 pr-4 text-right">{s.periodEndMs ? clock.day(s.periodEndMs) : "—"}</td>
                    <td className="py-2.5 pr-4 text-right">{money(s.refundedUnits)}</td>
                    <td className="py-1 text-right">
                      {s.status === "active" && s.nextDailyUsd > 0 && offer.status !== "closed" && !late ? (
                        <Button size="sm" variant="ghost" className="h-9" isDisabled={task.busy} onPress={() => (s.renewal?.declined ? void decide(s, false) : decline(s))}>
                          {s.renewal?.declined ? w("恢复续订", "Renew again") : w("到期不续", "Do not renew")}
                        </Button>
                      ) : null}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}
      {task.error ? <Alert status="danger" className="mt-3">{task.error}</Alert> : null}
      {editing && policy ? <Edit offer={offer} policy={policy} peers={shop.filter((item) => item.id !== offer.id && family(item) === family(offer)).map((item) => item.rateMilli)} close={() => edit(false)} done={() => { edit(false); refresh(); }} /> : null}
      <ConfirmAlertDialog
        open={closing}
        busy={task.busy}
        title={w("下架这块额度？", "Close this listing?")}
        description={
          offer.buyers
            ? w(`不再接新订单。${offer.buyers} 个买家用到各自到期为止，之后不续订。下架后不能恢复，只能重新上架。`, `No new orders. ${offer.buyers} buyers keep it until their period ends and it does not renew. This cannot be undone.`)
            : w("不再接新订单。下架后不能恢复，只能重新上架。", "No new orders. This cannot be undone; you can list it again.")
        }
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

function Edit({ offer, policy, peers, close, done }: { offer: Offer; policy: Policy; peers: number[]; close: () => void; done: () => void }) {
  const w = useWords();
  const task = useTask();
  const [terms, setTerms] = React.useState({ totalDailyUsd: offer.totalDailyUsd, minDailyUsd: offer.minDailyUsd, trialEnabled: offer.trialEnabled });
  const rate = useRate(offer.rateMilli);
  return (
    <Dialog
      title={w("修改挂售", "Edit the listing")}
      subtitle={`${planName(offer)} · ${offer.shareName ?? ""}`}
      close={close}
      footer={
        <>
          <Button variant="ghost" className="min-h-11 px-5" onPress={close}>{w("取消", "Cancel")}</Button>
          <Button
            variant="primary"
            className="min-h-11 px-5"
            isDisabled={task.busy || rate.rate === null}
            onPress={() => void task.run(async () => { await daily("me/offers/" + offer.id, "PATCH", { terms: { ...terms, rateMilli: rate.rate }, revision: offer.revision }); done(); })}
          >
            {w("保存", "Save")}
          </Button>
        </>
      }
    >
      <TermsFields prefix="daily-edit" terms={terms} change={setTerms} rate={rate} policy={policy} peers={peers} capacity={offer.capacity} />
      <p className={sub}>
        {w("新条件只影响新订单。已有买家本期不变，下期按到期前 72 小时的价格续订；涨价要买家确认，不确认就到期结束。", "New terms apply to new orders. Existing buyers keep this period and renew at the price that stands 72 hours before it ends; a rise needs their consent.")}
        {terms.totalDailyUsd < offer.soldDailyUsd ? w(` 已售 $${offer.soldDailyUsd}/天，高于新的总额，已有买家不受影响，只是不再接新订单。`, ` $${offer.soldDailyUsd} a day is already sold; those buyers keep it.`) : ""}
      </p>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}
