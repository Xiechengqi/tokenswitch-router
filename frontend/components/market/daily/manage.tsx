"use client";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ClaimRecord, ClaimStatus } from "../claims";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { Dialog, Empty, field, heading } from "@/components/market/token/common";
import { cn } from "@/lib/utils";
import { card, daily, Facts, sub, Tag, useClock, useDaily, useTask, useWords } from "./common";
import { outageReason } from "./messages";
import { DAY, duration, money, planName, used, type Claim, type Detail, type Policy } from "./model";

type Overview = {
  policy: Policy;
  claims: (Claim & { subscriptionId: string; share: string; disputableUnits: string })[];
  activeOffers: number;
  paidSubscriptions: number;
  openOutages: number;
  mismatches: string[];
  privateUse: PrivateUse[];
};
/** A seller who may have used an account somebody rented. */
type PrivateUse = {
  id: string;
  subscriptionId: string;
  shareId: string;
  shareName: string | null;
  day: number;
  source: string;
  gapMilli: number | null;
  status: "suspected" | "confirmed" | "dismissed";
  note: string | null;
  createdMs: number;
  decidedMs: number | null;
  buyerEmail: string;
  sellerEmail: string;
  selfPicos: string | null;
};

export function Manage({ changed }: { changed: () => void }) {
  const w = useWords();
  const clock = useClock();
  const [version, bump] = React.useReducer((n: number) => n + 1, 0);
  const { data, error, loading } = useDaily<Overview>("admin", version, 30_000);
  const { t } = useLocaleText();
  const [deciding, decide] = React.useState<Overview["claims"][number]>();
  // Saving gives the policy a new version and the form starts over with it.
  const [saved, setSaved] = React.useState(false);
  const refresh = () => {
    bump();
    changed();
  };
  if (!data)
    return error ? <Alert status="danger">{error}</Alert> : <p role="status" className="py-10 text-center text-sm text-slate-600">{loading ? w("正在加载…", "Loading…") : null}</p>;
  const waiting = data.claims.filter((claim) => !claim.resolvedMs && claim.response !== "waiting");
  const seller = data.claims.filter((claim) => !claim.resolvedMs && claim.response === "waiting");
  const decided = data.claims.filter((claim) => claim.resolvedMs);
  return (
    <div className="grid min-w-0 gap-5">
      {error ? <Alert status="danger">{error}</Alert> : null}
      {data.mismatches.length ? (
        <Alert status="danger">{w(`有 ${data.mismatches.length} 笔资金与账本对不上，已暂停它们的退款和放款：`, `${data.mismatches.length} amounts do not match the ledger and are frozen: `)}{data.mismatches.join(", ")}</Alert>
      ) : null}
      <dl className="flex flex-wrap gap-x-8 gap-y-3 tabular-nums">
        {([[w("在售商品", "On sale"), data.activeOffers], [w("正式订阅", "Subscriptions"), data.paidSubscriptions], [w("正在中断的 Share", "Shares down"), data.openOutages]] as const).map(([name, value]) => (
          <div key={name}><dt className={sub}>{name}</dt><dd className="text-lg font-semibold text-slate-900">{value}</dd></div>
        ))}
      </dl>
      {([waiting, seller]).map((items, index) => !index || items.length ? (
        <section key={index} className="grid min-w-0 gap-2" aria-labelledby={`daily-claims-${index}`}>
          <h3 id={`daily-claims-${index}`} className={cn(heading, !index && items.length > 0 && "text-amber-700")}>
            {index ? t("market.claim.waiting") : w("待处理申诉", "Open claims")}
            {items.length ? <span className={cn("ml-1.5 tabular-nums", index ? "text-slate-400" : "text-amber-600")}>{items.length}</span> : null}
          </h3>
          {items.length ? (
            <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-300 bg-white">
              {items.map((claim) => (
                <li key={claim.id} className="flex min-w-0 flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-4 py-3 last:border-b-0">
                  <div className="min-w-0 flex-1 basis-64 text-sm">
                    <ClaimRecord claim={claim} />
                    <p className={cn(sub, "tabular-nums [overflow-wrap:anywhere]")}>{clock.day(claim.day * DAY)} · {claim.share} · {money(claim.disputableUnits)}</p>
                  </div>
                  <Button size="sm" variant="primary" className="h-9" onPress={() => decide(claim)}>{w("查看并处理", "Decide")}</Button>
                </li>
              ))}
            </ul>
          ) : <Empty>{w("没有待处理的申诉。", "No open claims.")}</Empty>}
        </section>
      ) : null)}
      <PrivateUses items={data.privateUse} refresh={refresh} />
      <Settings key={data.policy.version} policy={data.policy} saved={saved} setSaved={setSaved} refresh={refresh} />
      {decided.length ? (
        <section className="grid min-w-0 gap-2 border-t border-slate-200 pt-5" aria-labelledby="daily-decided">
          <h3 id="daily-decided" className={heading}>{w("已处理申诉", "Decided claims")}<span className="ml-1.5 tabular-nums text-slate-400">{decided.length}</span></h3>
          <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
            {decided.map((claim) => (
              <li key={claim.id} className="grid gap-0.5 border-b border-slate-200 px-4 py-3 text-sm last:border-b-0">
                <p className="flex flex-wrap items-center gap-2 [overflow-wrap:anywhere]">
                  <Tag tone={claim.resolution === "refund" ? "ok" : "idle"}><ClaimStatus claim={claim} fallback={w("已退款", "Refunded")} /></Tag>
                </p>
                <ClaimRecord claim={claim} />
                <p className={cn(sub, "tabular-nums")}>{clock.day(claim.day * DAY)} · {claim.share}</p>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {deciding ? <Decide claim={deciding} close={() => decide(undefined)} done={() => { decide(undefined); refresh(); }} /> : null}
    </div>
  );
}

function PrivateUses({ items, refresh }: { items: PrivateUse[]; refresh: () => void }) {
  const w = useWords();
  const clock = useClock();
  const task = useTask();
  const waiting = items.filter((item) => item.status === "suspected").length;
  if (!items.length) return null;
  const decide = (id: string, confirm: boolean) =>
    task.run(async () => {
      await daily(`admin/private-use/${id}/decide`, "POST", { confirm, note: "" });
      refresh();
    });
  return (
    <section className="grid min-w-0 gap-2" aria-labelledby="daily-private">
      <h3 id="daily-private" className={cn(heading, waiting && "text-amber-700")}>
        {w("整租期间的私用", "Private use of rented accounts")}{waiting ? <span className="ml-1.5 tabular-nums text-amber-600">{waiting}</span> : null}
      </h3>
      <ul className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
        {items.map((item) => (
          <li key={item.id} className="flex min-w-0 flex-wrap items-center justify-between gap-3 border-b border-slate-200 px-4 py-3 last:border-b-0">
            <div className="min-w-0 flex-1 basis-64 text-sm">
              <p className="flex flex-wrap items-center gap-2 [overflow-wrap:anywhere]">
                <Tag tone={item.status === "suspected" ? "warn" : item.status === "confirmed" ? "danger" : "idle"}>
                  {item.status === "suspected" ? w("待确认", "To check") : item.status === "confirmed" ? w("已记违规", "Recorded") : w("已忽略", "Dismissed")}
                </Tag>
                {item.gapMilli !== null
                  ? w(`官方已用比例比本机记录多 ${(item.gapMilli / 10).toFixed(1)}% 周额度`, `The official percentage is ${(item.gapMilli / 10).toFixed(1)}% of a week above the recorded use`)
                  : w(`自用 $${used(item.selfPicos).toFixed(2)}，超过自查额度`, `Used $${used(item.selfPicos).toFixed(2)}, beyond the allowance`)}
              </p>
              <p className={cn(sub, "tabular-nums [overflow-wrap:anywhere]")}>
                {clock.day(item.day * DAY)} · {item.shareName ?? item.shareId} · {w("卖家", "Seller")} {item.sellerEmail} · {w("租客", "Renter")} {item.buyerEmail}{item.note ? " · " + item.note : ""}
              </p>
            </div>
            {item.status === "suspected" ? (
              <div className="flex gap-2">
                <Button size="sm" variant="outline" className="h-9" isDisabled={task.busy} onPress={() => void decide(item.id, false)}>{w("忽略", "Dismiss")}</Button>
                <Button size="sm" variant="primary" className="h-9" isDisabled={task.busy} onPress={() => void decide(item.id, true)}>{w("确认私用", "Confirm")}</Button>
              </div>
            ) : null}
          </li>
        ))}
      </ul>
      {waiting ? <p className={sub}>{w("比例只是估算。先问过卖家再确认；确认后租客可以退掉剩余天数，卖家的私用次数会公开。", "The percentage is an estimate. Ask the seller first: once confirmed the renter may leave with a refund and the count is public.")}</p> : null}
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </section>
  );
}

function Decide({ claim, close, done }: { claim: Overview["claims"][number]; close: () => void; done: () => void }) {
  const w = useWords();
  const clock = useClock();
  const task = useTask();
  const [note, setNote] = React.useState("");
  const { data, error } = useDaily<Detail & { buyerEmail: string }>("admin/subscriptions/" + claim.subscriptionId);
  const day = data?.days.find((found) => found.day === claim.day);
  const spent = data?.usage.find((found) => found.day === claim.day);
  const outages = (data?.outages ?? []).filter((o) => o.startedMs < (claim.day + 1) * DAY && (o.endedMs ?? Date.now()) > claim.day * DAY);
  const resolve = (refund: boolean) =>
    task.run(async () => {
      await daily(`admin/claims/${claim.id}/resolve`, "POST", { refund, note: note.trim(), response: claim.response });
      done();
    });
  return (
    <Dialog
      title={w("处理申诉", "Decide a claim")}
      subtitle={data ? `${planName(data, w)} · ${data.shareName ?? ""}` : claim.share}
      close={close}
      footer={
        <>
          <Button variant="outline" className="min-h-11 px-5" isDisabled={task.busy} onPress={() => void resolve(false)}>{w("不成立", "Reject")}</Button>
          <Button variant="primary" className="min-h-11 px-5" isDisabled={task.busy} onPress={() => void resolve(true)}>{w(`成立，退 ${money(claim.disputableUnits)}`, `Refund ${money(claim.disputableUnits)}`)}</Button>
        </>
      }
    >
      <ClaimRecord claim={claim} />
      {error ? <Alert status="danger">{error}</Alert> : null}
      {data ? (
        <Facts
          rows={[
            [w("日期", "Day"), clock.day(claim.day * DAY)],
            [w("买家", "Buyer"), data.buyerEmail],
            [w("用量", "Used"), `$${used(spent?.usedPicos).toFixed(2)}` + (data.whole ? "" : ` / $${day?.quotaUsd ?? data.currentDailyUsd}`)],
            [w("系统记录的中断", "Recorded downtime"), day?.downSeconds ? duration(day.downSeconds * 1000, w) : w("没有", "None")],
            [w("当天费用", "Fee"), money(day?.feeUnits ?? 0)],
            [w("已自动退款", "Already refunded"), money(day?.refundUnits ?? 0)],
          ]}
        />
      ) : null}
      {outages.length ? (
        <ul className={cn(sub, "tabular-nums")}>
          {outages.map((o) => <li key={o.startedMs}>{clock.at(o.startedMs)} – {o.endedMs ? clock.at(o.endedMs) : w("仍在中断", "still down")} · {outageReason(o.reason, w)}</li>)}
        </ul>
      ) : null}
      <label className="grid gap-1.5 text-sm font-medium text-slate-900">
        {w("说明（买卖双方都能看到）", "Note, shown to both sides")}
        <textarea className={cn(field, "h-20 w-full py-2 font-normal leading-6")} maxLength={500} value={note} onChange={(event) => setNote(event.target.value)} />
      </label>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </Dialog>
  );
}

function Settings({ policy, saved, setSaved, refresh }: { policy: Policy; saved: boolean; setSaved: (saved: boolean) => void; refresh: () => void }) {
  const w = useWords();
  const task = useTask();
  const fields: [keyof Policy, string, string, number][] = [
    ["minDailyUsd", w("平台最低购买", "Smallest purchase"), w("美元/天", "USD a day"), 1],
    ["maxBuyers", w("每个 Share 最多买家", "Buyers per Share"), w("人", ""), 1],
    ["maxParallel", w("每人最多同时请求", "Requests at once per buyer"), w("个", ""), 1],
    ["outageFailures", w("连续失败几次算中断", "Failures in a row that mean down"), w("次", ""), 1],
    ["outageMinutes", w("这些失败要在几分钟内", "Within"), w("分钟", "min"), 1],
    ["trialUsdMicros", w("试用额度", "Trial quota"), w("美元", "USD"), 1_000_000],
    ["trialHours", w("试用时长", "Trial length"), w("小时", "hours"), 1],
  ];
  const [draft, setDraft] = React.useState(() => Object.fromEntries(fields.map(([key, , , scale]) => [key, String(Number(policy[key]) / scale)])));
  // The switch leaves half-typed settings alone.
  const save = (salesEnabled: boolean, settings: boolean) =>
    task.run(async () => {
      setSaved(false);
      const numbers = Object.fromEntries(fields.map(([key, , , scale]) => [key, settings ? Math.round(Number(draft[key]) * scale) : policy[key]]));
      await daily("admin/policy", "PUT", { ...numbers, version: policy.version, salesEnabled });
      setSaved(settings);
      refresh();
    });
  return (
    <section className={cn(card, "grid gap-5")} aria-labelledby="daily-settings">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0 flex-1 basis-72">
          <h3 id="daily-settings" className="flex items-center gap-2 text-sm font-semibold text-slate-900">
            {w("销售", "Sales")} <Tag tone={policy.salesEnabled ? "ok" : "idle"}>{policy.salesEnabled ? w("已开启", "On") : w("未开启", "Off")}</Tag>
          </h3>
          <p className={sub}>
            {policy.salesEnabled
              ? w("关闭后停止新购、扩容和试用；已有订阅照常续订、结算和退款。", "Turning it off stops new orders, growth and trials. Running subscriptions renew, settle and refund as usual.")
              : w("开启后所有人看到新的 Share 市场，同时不能再新建旧车位；已租的旧车位照常。", "Turning it on shows this market to everyone and stops new seats. Rented seats go on.")}
          </p>
        </div>
        <Button variant={policy.salesEnabled ? "outline" : "primary"} size="sm" className="h-9" isDisabled={task.busy} onPress={() => void save(!policy.salesEnabled, false)}>
          {policy.salesEnabled ? w("关闭销售", "Turn off") : w("开启销售", "Turn on")}
        </Button>
      </div>
      <form className="grid gap-4 border-t border-slate-200 pt-4" onSubmit={(event) => { event.preventDefault(); void save(policy.salesEnabled, true); }}>
        <div className="grid gap-x-6 gap-y-4 sm:grid-cols-2 lg:grid-cols-4">
          {fields.map(([key, name, unit]) => (
            <label key={key} className="grid content-start gap-1.5 text-xs font-medium text-slate-700">
              {name}
              <span className="flex items-center gap-2 font-normal text-slate-600">
                <input className={cn(field, "w-24 tabular-nums")} inputMode="decimal" value={draft[key]} onChange={(event) => { setSaved(false); setDraft({ ...draft, [key]: event.target.value }); }} />
                {unit}
              </span>
            </label>
          ))}
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <Button type="submit" variant="outline" size="sm" className="h-9" isDisabled={task.busy}>{w("保存设置", "Save")}</Button>
          {saved ? <span role="status" className="text-xs text-emerald-700">{w("已保存", "Saved")}</span> : null}
        </div>
      </form>
      {task.error ? <Alert status="danger">{task.error}</Alert> : null}
    </section>
  );
}
