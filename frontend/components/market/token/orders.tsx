"use client";
import { apiNames } from "./endpoints";
import * as React from "react";
import { ApiError } from "@/lib/api";
import { Alert, Button } from "@heroui/react";
import { ChevronRight, Fingerprint, ListChecks, ReceiptText } from "lucide-react";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { InfoHint } from "@/components/common/info-hint";
import { StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import {
  api,
  CopyValue,
  date,
  Dialog,
  Empty,
  field,
  heading,
  LowBalance,
  money,
  multiple,
  providerName,
  muted,
  panel,
  sum,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type KeyInfo,
  type Ledger,
  type Order,
  type SchedulingStats,
  type Words,
} from "./common";

export type Operation = {
  rule?: number;
  expectedRevision?: number;
  holdId?: string;
  action: string;
  subject: string;
  label: string;
  kind?: string;
};
const TONES: Record<string, RentalTone> = {
  success: "ok",
  active: "info",
  awaiting_usage: "info",
  buyer_cancelled: "idle",
  interrupted: "warn",
  failed: "danger",
};
const estimated = (o: Order) => o.status === "buyer_cancelled" && o.reason !== "stop_measured";
export function claimText(w: Words, c: NonNullable<Order["claim"]>) {
  if (c.closeReason === "matured_without_decision")
    return w("到期未裁决，卖家已到账", "Paid at maturity without a ruling");
  if (c.closeReason === "historical_credit") return w("历史到账，复核后结案", "Historical payout reconciled");
  return {
    open: w("争议处理中", "Dispute under review"),
    refunded: w("争议成立，已退款", "Dispute accepted, refunded"),
    released: w("历史争议已关闭", "Historical dispute closed"),
    dismissed: w("申诉已驳回", "Dispute dismissed"),
  }[c.resolution ?? "open"];
}
export function names(w: Words): Record<string, string> {
  return {
    active: w("执行中", "Active"),
    verification: w("用量核验暂时受阻", "Usage verification delayed"),
    execution_mismatch: w("执行模型或服务档不符，未收费", "Execution mismatch, not charged"),
    restrict: w("增加冻结", "Hold applied"),
    review: w("复核决定", "Decision"),
    repair_claim: w("历史案件结案", "Historical case closed"),
    usage_exception: w("用量差错", "Usage exception"),
    resolve_exception: w("登记处理结果", "Resolution recorded"),
    legacy_review_required: w("历史冻结原因待确认", "Legacy hold needs review"),
    reconciliation_required: w("账务需复核", "Accounting review required"),
    risk: w("风控冻结", "risk hold"),
    evidence: w("用量冻结", "usage hold"),
    legacy: w("历史冻结", "legacy hold"),
    stop_reference: w("停止，按可比订单与估算取低", "Stopped at lower comparable rate"),
    stop_measured: w("停止，按实测计费", "Stopped with measured usage"),
    stop_estimate: w("停止，按已用估算计费", "Stopped, usage so far estimated"),
    stop_no_reference: w("停止，无可比订单，免费", "Stopped without comparable usage, free"),
    stop_unverified: w("停止，用量无法核验，免费", "Unverified stop, free"),
    empty_output: w("未产生可用输出", "Empty response"),
    late_usage_conflict: w("迟到用量冲突", "Late usage conflict"),
    reference_conflict: w("参考订单存在用量冲突", "Reference usage conflict"),
    both: w("终帧与回执", "Response and receipt"),
    terminal: w("终帧", "Response"),
    identity: w("收款身份待确认", "Payee needs verification"),
    finance: w("资金核验受阻", "Payout check blocked"),
    awaiting_usage: w("用量待核", "Awaiting usage"),
    success: w("成功", "Success"),
    interrupted: w("中断", "Interrupted"),
    buyer_cancelled: w("主动取消", "Buyer stopped"),
    failed: w("失败", "Failed"),
    pending: w("待到账", "Pending"),
    disputed: w("收益冻结", "Payout on hold"),
    refunded: w("已退款", "Refunded"),
    credited: w("已到账", "Credited"),
    completed: w("正常完成", "Completed"),
    explicit_stop: w("买家主动停止", "Stopped by the buyer"),
    truncated: w("达到输出长度上限", "Output limit reached"),
    interruption_limit: w("断开次数过多，按估算计费", "Too many disconnects, usage estimated"),
    usage_out_of_range: w("用量异常，未收费", "Implausible usage, not charged"),
    content_filtered: w("内容被过滤", "Content filtered"),
    outcome_unknown: w("无法确认执行结果", "Unknown outcome"),
    supply_unreachable: w("卖家设备无法连接", "Seller unreachable"),
    missing_usage: w("用量核对超时", "Usage timeout"),
    execution_expired: w("执行超时", "Execution expired"),
    router_restarted: w("平台重启中断", "Platform restarted"),
    downstream_closed: w("连接断开", "Disconnected"),
    downstream_stalled: w("接收超时", "Read timeout"),
    no_confirmed_execution: w("未确认执行", "Execution unconfirmed"),
    upstream_error: w("上游故障", "Upstream error"),
    freshInput: w("未缓存输入", "Uncached input"),
    output: w("输出", "Output"),
    cacheRead: w("缓存读", "Cache read"),
    cacheWrite5m: w("短期缓存写入", "Short cache write"),
    cacheWrite1h: w("长期缓存写入", "Long cache write"),
    cacheWriteUnknown: w("缓存写（未分档）", "Cache write, unknown TTL"),
    capacity_or_revision: w("容量或授权已变更", "Capacity or grant changed"),
    transport_unknown: w("传输结果未知", "Unknown delivery"),
    binding_changed: w("绑定已更新", "Binding changed"),
    rejected: w("上游拒绝请求", "Upstream rejection"),
    deadline: w("超过请求时限", "Time limit exceeded"),
    incomplete_response: w("响应未完整送达", "Incomplete delivery"),
    invalid_stream: w("流格式异常", "Invalid stream"),
    invalid_response_body: w("响应体异常或超出限制", "Invalid or oversized response"),
    client_declined: w("Client 未接受请求", "Client declined"),
    capacity: w("并发已满", "At capacity"),
    grant_busy: w("市场授权并发已满", "Market grant full"),
    share_busy: w("Share 并发已满", "Share full"),
    account_busy: w("账号池繁忙", "Account busy"),
    model_throttled: w("上游模型暂时限流", "Model throttled"),
    client_busy: w("Client 资源不足", "Client at capacity"),
    grant_exhausted: w("授权额度耗尽", "Grant exhausted"),
    grant_unavailable: w("额度暂不可用", "Quota unavailable"),
    binding_filtered: w("供应商已过滤模型", "Model filtered locally"),
    session: w("复用会话", "Session reused"),
    fallback: w("低价池暂不可用", "Lower price unavailable"),
    balance: w("同价负载均衡", "Load balancing"),
    rotation: w("同价轮转", "Rotation"),
    shadow: w("模拟均衡", "Shadow"),
    balanced: w("负载均衡", "Balanced"),
    quality: w("同负载按质量调节", "Quality adjustment"),
    neutral: w("不影响供给", "No penalty"),
    schedule_closed: w("接单许可已到期", "Permit expired"),
    schedule_changed: w("接单时段已变更", "Selling hours changed"),
    supply_changed: w("供给资格已变更", "Supply changed"),
    clock_skew: w("时钟偏差", "Clock skew"),
    schedule_pending: w("接单时段待确认", "Hours pending"),
    schedule_applied: w("接单时段已生效", "Hours applied"),
    model: w("池内模型", "Model in pool"),
    account: w("账号池", "Account pool"),
    denied: w("模型停用", "Model disabled"),
    client: w("当前 Client", "Client"),
    grant: w("市场授权", "Market grant"),
    binding: w("当前模型绑定", "Model binding"),
    share: w("当前 Share", "Share"),
    suspect: w("结果待观察", "Uncertain outcome"),
    throttled: w("池内模型短休", "Temporary model pause"),
    unknown: w("无法确认执行结果", "Unknown outcome"),
    account_unavailable: w("上游账号不可用", "Account unavailable"),
    model_capacity: w("模型繁忙", "Model busy"),
    model_denied: w("模型不可访问", "Model denied"),
    upstream_timeout: w("上游超时", "Upstream timeout"),
    conflicting_receipt: w("回执冲突", "Conflicting receipt"),
    stream_error: w("传输异常", "Stream error"),
    unpriced_usage: w("用量无法计价", "Missing usage tariff"),
    other_cancellation: w("服务中断", "Service interrupted"),
    output_limited: w("输出受限", "Output limited"),
    invalid_request: w("请求错误", "Invalid request"),
    content_refusal: w("内容拒绝", "Refusal"),
    no_supply: w("供给不足", "No supply"),
    settings: w("修改设置", "Settings changed"),
    block: w("暂停", "Blocked"),
    unblock: w("恢复", "Unblocked"),
    restore_model: w("恢复探测", "Recovery probe"),
    dismiss_claim: w("驳回争议", "Dispute dismissed"),
    claim: w("买家提交争议", "Dispute submitted"),
    usage_rejected: w("拒收异常用量", "Usage rejected"),
    create_paid_key: w("创建 Key", "Key created"),
    reveal_paid_key: w("查看 Key", "Key viewed"),
    update_paid_key: w("修改 Key", "Key changed"),
    rotate_paid_key: w("换新 Key", "Key replaced"),
    revoke_paid_key: w("撤销 Key", "Key revoked"),
  };
}
function keyText(w: Words, o: Order) {
  return o.keyId === "web" ? w("网页体验", "Web preview") : o.keyLabel || w("已删除的 Key", "Removed key");
}
function net(o: Order, seller: boolean) {
  return money(BigInt(o.paidUnits) - (seller ? BigInt(o.feeUnits) : 0n));
}
/** The seller's two pages: what is listed, and what it earned. */
export function SellingTabs({ earnings, choose }: { earnings: boolean; choose: (earnings: boolean) => void }) {
  const w = useWords();
  return (
    <div role="group" aria-label={w("挂售", "Sell")} className="flex gap-1">
      {[false, true].map((v) => (
        <button key={String(v)} className={tab(v === earnings)} aria-pressed={v === earnings} onClick={() => choose(v)}>
          {v ? w("收益明细", "Earnings") : w("我的挂售", "Listings")}
        </button>
      ))}
    </div>
  );
}
export function Orders({
  mode,
  back,
  keyId,
  receipt,
  dismissReceipt,
  version,
  refresh,
}: {
  /** Show one API key's orders first. */
  keyId: string;
  receipt: string;
  dismissReceipt: () => void;
  version: number;
  refresh: () => void;
} & ({ mode: "audit" | "usage"; back?: never } | { mode: "earnings"; back: () => void })) {
  const w = useWords(),
    labels = names(w);
  const admin = mode === "audit";
  const seller = mode === "earnings";
  const [filters, setFilters] = React.useState(keyId ? "key=" + encodeURIComponent(keyId) : "");
  const [draftKey, setDraftKey] = React.useState(keyId);
  const [offset, setOffset] = React.useState(0);
  const [selected, setSelected] = React.useState(receipt);
  const select = (id: string) => {
    if (receipt && receipt !== id) dismissReceipt();
    setSelected(id);
  };
  const [op, act] = React.useState<Operation>();
  const res = useData<Ledger>(
    (admin ? "admin/orders" : seller ? "me/earnings" : "me/orders") + "?offset=" + offset + "&" + filters,
    version,
    30000,
  );
  const data = res.data,
    rows = data?.summary ?? [],
    listed = data?.items.find((o) => o.id === selected);
  // Keep the full ledger behind the dialog, even if the target is
  // older than the first page. Only ask for the signed-in buyer's order.
  const lookup = useData<Ledger>(
    !admin && !seller && receipt && receipt === selected && data && !listed
      ? "me/orders?id=" + encodeURIComponent(receipt)
      : null,
    version,
    30000,
  );
  const keys = useData<{ items: KeyInfo[] }>(admin || seller ? null : "me/keys", version);
  const order = listed ?? lookup.data?.items[0];
  const metrics = [
    ...(data?.wallet ? [[w("可用余额", "Available"), money(data.wallet.availableUnits)]] : []),
    seller
      ? [w("待到账", "Pending"), money(sum(rows, "pendingUnits"))]
      : [w("在途冻结", "Held for orders"), money(sum(rows, "heldUnits"))],
    [seller ? w("今日净收益", "Net today") : w("今日实付", "Paid today"), money(sum(rows, "todayUnits"))],
    [seller ? w("本月净收益", "Net this month") : w("本月实付", "Paid this month"), money(sum(rows, "monthUnits"))],
    ...(admin || seller ? [[w("累计短收", "Total shortfall"), money(sum(rows, "shortfallUnits"))]] : []),
    ...((admin || seller) && sum(rows, "disputedUnits") > 0n
      ? [[w("收益冻结", "Payout on hold"), money(sum(rows, "disputedUnits"))]]
      : []),
  ];
  return (
    <div className="grid min-w-0 gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {back ? (
          <SellingTabs earnings choose={(earnings) => !earnings && back()} />
        ) : (
          <h3 className={heading}>{admin ? w("全站订单", "All orders") : w("消费记录", "Spending")}</h3>
        )}
        <span className={"ml-auto " + muted}>UTC</span>
        <MarketRefreshButton busy={res.loading} onRefresh={refresh} />
      </div>
      {admin ? <Scheduling version={version} /> : null}
      {res.error || lookup.error ? <Alert status="danger">{res.error || lookup.error}</Alert> : null}
      {keys.error && <Alert status="warning">{keys.error}</Alert>}
      {lookup.data && !order ? (
        <Alert status="warning">{w("当前账号未找到该订单。", "Order not found for this account.")}</Alert>
      ) : null}
      {data?.claimSlots === 0 ? (
        <Alert status="warning">
          {w(
            "已有 5 笔争议待处理，结案后可继续提交。",
            "Five disputes are open. You may file again when a case closes.",
          )}
        </Alert>
      ) : null}
      {data?.wallet && BigInt(data.wallet.availableUnits) < 864000n ? (
        <LowBalance view="usage" shortfall={(864000n - BigInt(data.wallet.availableUnits)).toString()} />
      ) : null}
      {data ? (
        <>
          {filters && (
            <p className={muted}>
              {admin
                ? w("以下为全站汇总，筛选只影响订单列表。", "Site-wide totals. Filters only affect the order list.")
                : w("以下为当前账号汇总，筛选只影响订单列表。", "Account totals. Filters only affect the order list.")}
            </p>
          )}
          <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
            {metrics.map(([label, value]) => (
              <div key={label} className={panel}>
                <div className={muted}>{label}</div>
                <div className="mt-1 break-all text-base font-semibold tabular-nums">{value}</div>
              </div>
            ))}
          </div>
          {rows.length ? (
            <details className={panel + " text-sm"}>
              <summary className="cursor-pointer font-medium">
                {w("按模型汇总", "By model")} · {rows.length}
              </summary>
              {rows.map((row) => (
                <div
                  className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-slate-200 pt-2"
                  key={row.model + row.shareId}
                >
                  <span className="min-w-0 flex-1 break-all font-medium">
                    {row.model}
                    {row.shareId ? <small className={"block " + muted}>{row.shareId}</small> : null}
                  </span>
                  <span className={muted}>
                    {w("今日", "Today")} {row.todayRequests} · {money(row.todayUnits)}
                  </span>
                  <span className={muted}>
                    {w("本月", "Month")} {money(row.monthUnits)}
                  </span>
                  <span className={muted}>
                    {w("成功 / 总请求", "Completed / total")} {row.successes}/{row.requests} ·{" "}
                    {w("缓存命中", "Cache hit")}{" "}
                    {row.inputs ? ((100 * row.cacheReads) / row.inputs).toFixed(1) + "%" : "—"}
                  </span>
                  {seller || admin ? (
                    <span className={muted}>
                      {w("首次成交", "First sale")} {date(row.firstSaleMs)} · {w("短收", "Shortfalls")} {row.shortfalls}{" "}
                      · {money(row.shortfallUnits)}
                    </span>
                  ) : null}
                  {admin ? (
                    <span className={muted}>
                      {w("停止 / 免费断开", "Stops / free disconnects")} {row.cancelled} / {row.dropped} ·{" "}
                      {w("最早冻结", "Oldest hold")} {date(row.unsettledSince)}
                    </span>
                  ) : null}
                </div>
              ))}
            </details>
          ) : null}
        </>
      ) : null}
      <form
        className="flex flex-wrap items-center gap-2"
        onReset={() => {
          setDraftKey("");
          setFilters("");
          setOffset(0);
        }}
        onSubmit={(e) => {
          e.preventDefault();
          const p = new URLSearchParams();
          for (const [key, v] of new FormData(e.currentTarget)) if (String(v).trim()) p.set(key, String(v).trim());
          setFilters(p.toString());
          setOffset(0);
          refresh();
        }}
      >
        {Object.entries({
          id: w("订单 ID", "Order ID"),
          model: w("模型 ID", "Model ID"),
          ...(admin ? { seller: w("卖家 ID", "Seller ID"), reason: w("故障码", "Reason code") } : {}),
        }).map(([key, label]) => (
          <input className={field + " w-36 flex-auto"} name={key} key={key} placeholder={label} aria-label={label} />
        ))}
        {!admin && !seller ? (
          <select
            className={field + " max-w-48"}
            name="key"
            aria-label="API Key"
            value={draftKey}
            onChange={(e) => setDraftKey(e.target.value)}
          >
            <option value="">{w("所有 Key", "All keys")}</option>
            {draftKey && draftKey !== "web" && !keys.data?.items.some((k) => k.id === draftKey) ? (
              <option value={draftKey}>
                {keys.loading ? "…" : w("所选 Key 不在列表中", "Selected key is not listed")}
              </option>
            ) : null}
            {keys.data?.items.map((k) => (
              <option value={k.id} key={k.id}>
                {k.label} …{k.suffix}
              </option>
            ))}
            <option value="web">{w("网页体验", "Web preview")}</option>
          </select>
        ) : null}
        <select className={field} name="status" aria-label={w("状态", "Status")}>
          <option value="">{w("所有状态", "All statuses")}</option>
          {[
            "active",
            "awaiting_usage",
            "success",
            "buyer_cancelled",
            "interrupted",
            "failed",
            "pending",
            "disputed",
            "refunded",
            "credited",
          ].map((s) => (
            <option value={s} key={s}>
              {labels[s]}
            </option>
          ))}
        </select>
        {admin ? (
          <>
            {[
              [
                "shortfall",
                w("短收", "Shortfall"),
                w(
                  "实收低于应收。可在订单中查看未收金额。",
                  "The amount collected was less than the amount due. Open the order to see the difference.",
                ),
              ],
              [
                "mismatch",
                w("账差", "Mismatch"),
                w(
                  "订单已结算，但尚未通过对账或存在未关闭的账务异常。",
                  "A settled order has not passed reconciliation or has an open accounting issue.",
                ),
              ],
              [
                "claimed",
                w("待处理争议", "Open dispute"),
                w(
                  "买家已提交争议，尚未结案。可在风控页复核。",
                  "A buyer filed a dispute that is still open. Review it under Risk.",
                ),
              ],
            ].map(([key, label, hint]) => (
              <span className="inline-flex h-9 items-center gap-1" key={key}>
                <label className="flex h-full cursor-pointer items-center gap-1 text-sm">
                  <input type="checkbox" name={key} value="true" />
                  {label}
                </label>
                <InfoHint label={label + w("说明", " details")}>{hint}</InfoHint>
              </span>
            ))}
          </>
        ) : null}
        <Button size="sm" className="h-9" type="submit" variant="outline">
          {w("筛选", "Filter")}
        </Button>
        {filters ? (
          <Button size="sm" className="h-9" type="reset" variant="ghost">
            {w("重置", "Reset")}
          </Button>
        ) : null}
      </form>
      {data?.items.length ? (
        <div className="divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-200 bg-white">
          {data.items.map((o) => (
            <button
              className="flex w-full items-center gap-3 px-4 py-3 text-left text-sm hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              key={o.id}
              onClick={() => select(o.id)}
            >
              <span className="grid min-w-0 flex-1 gap-1">
                <b className="truncate font-medium">
                  {o.model} · {apiNames[o.api ?? "responses"]}
                </b>
                <span className={"truncate " + muted}>
                  {date(o.startedMs)} · {!admin && !seller ? keyText(w, o) : o.id.slice(0, 8)}
                </span>
              </span>
              <span className="grid shrink-0 justify-items-end gap-0.5">
                <StatusChip tone={TONES[o.status] ?? "idle"}>{labels[o.status] ?? o.status}</StatusChip>
                {o.claim ? (
                  <small className="text-[11px] text-amber-800">{claimText(w, o.claim)}</small>
                ) : o.payout && (seller || admin || o.payout === "refunded") ? (
                  <small className="text-[11px] text-slate-600">{labels[o.payout]}</small>
                ) : null}
              </span>
              <span className="max-w-[40%] break-all text-right font-medium tabular-nums">
                {net(o, seller)}
                {o.verified === 0 && o.settledMs ? (
                  <small className="block text-rose-700">{w("账差", "Mismatch")}</small>
                ) : null}
              </span>
              <ChevronRight className="size-4 shrink-0 text-slate-500" />
            </button>
          ))}
        </div>
      ) : data ? (
        <Empty>
          {filters ? w("没有符合筛选条件的订单", "No orders match your filters") : w("暂无订单", "No orders")}
        </Empty>
      ) : null}
      {offset || data?.hasMore ? (
        <div className="flex justify-end gap-2">
          <Button variant="outline" isDisabled={offset === 0} onPress={() => setOffset(offset - 50)}>
            {w("上一页", "Previous")}
          </Button>
          <Button variant="outline" isDisabled={!data?.hasMore} onPress={() => setOffset(offset + 50)}>
            {w("下一页", "Next")}
          </Button>
        </div>
      ) : null}
      {admin && data?.events?.length ? <Changes events={data.events} labels={labels} /> : null}
      {op ? (
        <OperationDialog
          op={op}
          close={() => act(undefined)}
          stale={refresh}
          done={() => {
            act(undefined);
            select("");
            refresh();
          }}
        />
      ) : order ? (
        <Details o={order} seller={seller} admin={admin} prompt={act} close={() => select("")} />
      ) : null}
    </div>
  );
}

/** Confirm one change to an order, buyer, seller or Share. */
export function OperationDialog({
  op,
  close,
  done,
  stale,
}: {
  op: Operation;
  close: () => void;
  done: () => void;
  /** The order moved on by itself; reload it behind the dialog. */
  stale: () => void;
}) {
  const w = useWords();
  const [reason, setReason] = React.useState("");
  const pending = React.useRef<{ key: string; id: string } | null>(null);
  const { run, busy, error } = useAction();
  const commit = () =>
    run(async () => {
      if (op.action === "cancel") {
        const reply = await api<{ accepted: boolean }>("me/orders/" + op.subject + "/cancel", "POST");
        if (!reply.accepted) {
          stale();
          throw Error(w("订单已结束或不再接受取消。", "This order can no longer be cancelled."));
        }
      } else if (op.action === "claim") {
        await api("me/orders/" + op.subject + "/dispute", "POST", { reason: reason.trim() });
      } else {
        const key = JSON.stringify([op, reason.trim()]);
        if (pending.current?.key !== key) pending.current = { key, id: crypto.randomUUID() };
        await api("admin/actions", "POST", {
          operationId: pending.current.id,
          expectedRevision: op.expectedRevision,
          holdId: op.holdId,
          action: op.action,
          subject: op.subject,
          kind: op.kind,
          reason: reason.trim(),
        }).catch((e: unknown) => {
          if (e instanceof ApiError && e.status === 409) {
            stale();
            throw Error(
              w(
                "订单已变更。请关闭确认窗口，核对最新状态再操作。",
                "This order changed. Close this dialog and review the latest state.",
              ),
            );
          }
          throw e;
        });
      }
      done();
    });
  return (
    <Dialog
      title={op.label}
      close={() => {
        if (!busy) close();
      }}
      subtitle={op.subject}
      footer={
        <Button
          className="h-11"
          variant="primary"
          isDisabled={busy || (op.action !== "cancel" && !reason.trim())}
          onPress={commit}
        >
          {w("确认", "Confirm")}
        </Button>
      }
    >
      <p>
        {op.action === "cancel"
          ? op.rule === 2
            ? w(
                "按输入和已收到的输出收费，最多 $0.10。还没有输出时免费。",
                "You pay for the input and the output received, up to $0.10. Before any output it is free.",
              )
            : w(
                "停止后按已用内容估算，输入按未缓存价计算。同一 Key 或网页体验在相同供应商、模型和单价下的最近正常实付更高时，按该金额收费。",
                "You pay the higher of estimated usage (uncached input) and the last successful payment for this key or web trial with the same supplier, model and rates.",
              )
          : op.action === "claim"
            ? w(
                "平台会核查这笔订单。成立后全额退回钱包，每笔订单只能提交一次。",
                "We will review this order. If accepted, the full amount returns to your wallet. One dispute per order.",
              )
            : op.action === "refunded"
              ? w(
                  "全额退回买家钱包并终止此订单的所有收益冻结。",
                  "Return the full payment to the buyer and end all payout holds on this order.",
                )
              : op.action === "dismiss_claim"
                ? w("关闭争议并解除本案冻结，其他冻结继续有效。", "Close the dispute and release only its own hold.")
                : w("操作会写入审计记录。", "This action will be audited.")}
      </p>
      {op.action === "cancel" ? null : (
        <textarea
          className={field + " min-h-24 py-2"}
          aria-label={w("原因", "Reason")}
          placeholder={
            op.action === "claim"
              ? w("说明问题，例如回答为空、用量明显偏高", "What went wrong, such as an empty answer or excessive usage")
              : w("填写原因", "Reason required")
          }
          value={reason}
          maxLength={op.action === "claim" ? 500 : 160}
          onChange={(e) => setReason(e.target.value)}
        />
      )}
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}

export function Details({
  o,
  admin,
  seller,
  prompt,
  close,
}: {
  o: Order;
  admin: boolean;
  seller: boolean;
  prompt: (op: Operation) => void;
  close: () => void;
}) {
  const w = useWords(),
    labels = names(w);
  // Filled in after the page rendered; the server checks the deadline again.
  const [openedAt] = React.useState(() => Date.now());
  const shortfall = BigInt(o.dueUnits) - BigInt(o.paidUnits);
  const usage = Object.entries(o.usage ?? {}).filter(([, v]) => v > 0);
  const billing = [
    ...(o.evidence && !o.evidence.shadow
      ? [
          [
            w("用量来源", "Evidence"),
            o.evidence.source === "client" ? w("Client 回执", "Client receipt") : (labels[o.evidence.source] ?? "—"),
          ],
          [w("核验截止", "Cutoff"), date(o.evidence.cutoffMs)],
        ]
      : []),
    ...(admin && o.evidence?.shadow && o.evidence.shadowDueUnits
      ? [
          [w("模拟应收", "Simulated charge"), money(o.evidence.shadowDueUnits)],
          [w("与实际应收差额", "Difference from charge"), money(o.evidence.deltaUnits ?? "0")],
        ]
      : []),
    ...(o.nextReviewMs ? [[w("复核期限", "Review by"), date(o.nextReviewMs)]] : []),
    ...(admin && o.checkedMs ? [[w("最近核验", "Last verified"), date(o.checkedMs)]] : []),
    ...(o.evidenceDueMs ? [[w("下次核验", "Next check"), date(o.evidenceDueMs)]] : []),
    ...(o.stop
      ? [
          [w("停止时间", "Stopped"), date(o.cancelMs)],
          [w("确认执行", "Executed"), o.stop.executed ? w("是", "Yes") : w("否", "No")],
          ...(o.stop.basis === "stop_reference"
            ? [
                [w("参考单实付", "Comparable payment"), money(o.stop.gross)],
                [w("本次估算上限", "Estimated ceiling"), money(o.stop.estimate)],
              ]
            : o.stop.basis === "stop_measured"
              ? [[w("本次实测费用", "Measured cost"), money(o.stop.gross)]]
              : o.stop.basis === "stop_estimate"
                ? [[w("本次估算费用", "Estimated cost"), money(o.stop.gross)]]
                : []),
          [w("停止费上限", "Stop cap"), money(o.stop.limit)],
          [w("政策减免", "Waived"), money(o.stop.waived)],
        ]
      : []),
    ...(o.paidOutMs ? [[w("到账 / 退款时间", "Payout or refund"), date(o.paidOutMs)]] : []),
    [estimated(o) ? w("应收（估算）", "Due (estimate)") : w("应收", "Due"), money(o.dueUnits)],
    [w("实付", "Paid"), money(o.paidUnits)],
    ...(shortfall > 0n ? [[w("余额不足未收", "Not collected"), money(shortfall)]] : []),
    ...(o.payout === "refunded" ? [[w("已退款", "Refunded"), money(o.paidUnits)]] : []),
    ...(seller || admin
      ? [
          [w("服务费", "Fee"), money(o.feeUnits)],
          [w("净收益", "Net"), net(o, true)],
          [w("收益状态", "Payout"), labels[o.payout ?? ""]],
          [w("原定成熟时间", "Scheduled maturity"), o.unlockMs ? date(o.unlockMs) : ""],
        ]
      : []),
    ...(!seller && !admin ? [["API Key", keyText(w, o)]] : []),
    [
      w("供应商", "Supplier"),
      o.supplier ? providerName(o.supplier, w) : "",
    ],
    [w("售价折扣", "Discount"), w("官方价", "list") + " × " + multiple(o.price.coefficientPpm)],
    ...(o.ceilingPpm ? [[w("本单最高倍率", "Order price cap"), "× " + multiple(o.ceilingPpm)]] : []),
    ...(o.lowestPpm && o.lowestPpm < o.price.coefficientPpm
      ? [
          [
            w("低价池暂不可用", "Lower price unavailable"),
            "× " + multiple(o.lowestPpm) + " → × " + multiple(o.price.coefficientPpm),
          ],
        ]
      : []),
    [w("价格版本", "Price revision"), o.price.priceRevision],
  ];
  const actions: Operation[] = [];
  if (admin) {
    if (o.payout === "pending" || o.payout === "disputed") {
      const holds = o.restrictions ?? [];
      if (o.claim && !o.claim.resolution && !holds.some((h) => h.kind === "claim"))
        actions.push({ action: "disputed", subject: o.id, label: w("冻结争议款", "Hold for dispute") });
      if (!holds.some((h) => h.kind === "risk"))
        actions.push({ action: "risk_hold", subject: o.id, label: w("独立冻结", "Risk hold") });
      for (const h of holds) {
        if (h.kind === "claim" || (h.kind === "evidence" && !o.exception?.closedMs)) continue;
        actions.push({
          action: "pending",
          subject: o.id,
          holdId: h.id,
          label: w("解除", "Release ") + (labels[h.kind] ?? h.kind),
        });
      }
      actions.push({ action: "refunded", subject: o.id, label: w("全额退款", "Full refund") });
    }
    if (o.exception && !o.exception.closedMs)
      actions.push({ action: "resolve_exception", subject: o.id, label: w("登记差错处理结果", "Record resolution") });
    for (const [kind, id, label] of [
      ["seller", o.seller, w("暂停卖家", "Block seller")],
      ["share", o.shareId, w("暂停供给", "Block Share")],
      ["buyer", o.buyer, w("暂停买家", "Block buyer")],
    ]) {
      if (id && label) actions.push({ action: "block", subject: id, label, kind });
    }
    if (o.claim && !o.claim.resolution)
      actions.unshift({ action: "dismiss_claim", subject: o.id, label: w("驳回争议", "Dismiss dispute") });
  } else if (!seller && o.status === "active")
    actions.push({ action: "cancel", subject: o.id, label: w("停止请求", "Stop request") });
  else if (
    !seller &&
    (o.allowedActions
      ? o.allowedActions.includes("claim")
      : !o.claim && (o.payout === "pending" || o.payout === "disputed") && (o.unlockMs ?? 0) > openedAt)
  )
    actions.push({ action: "claim", subject: o.id, label: w("提交争议", "Dispute this charge") });
  const available = actions.filter(
    (a) => a.action === "block" || !o.allowedActions || o.allowedActions.includes(a.action),
  );
  return (
    <Dialog
      title={o.model + " · " + apiNames[o.api ?? "responses"]}
      subtitle={date(o.startedMs)}
      close={close}
      footer={
        available.length ? (
          <div className="flex flex-wrap justify-end gap-2">
            {available.map((a) => (
              <Button
                key={a.label}
                className="h-11"
                variant="outline"
                onPress={() => prompt({ ...a, expectedRevision: o.revision, rule: o.stopRule ?? o.rule })}
              >
                {a.label}
              </Button>
            ))}
          </div>
        ) : undefined
      }
    >
      <div className="grid gap-1">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-2xl font-semibold tabular-nums tracking-tight text-slate-900">{net(o, seller)}</p>
          <StatusChip tone={TONES[o.status] ?? "idle"}>{labels[o.status] ?? o.status}</StatusChip>
        </div>
        <p className={muted}>
          {seller ? w("净收益", "Net income") : w("实付", "Paid")}
          {o.reason && o.reason !== "completed" ? " · " + (labels[o.reason] ?? o.reason) : ""}
          {o.payout === "refunded" ? " · " + labels.refunded : ""}
        </p>
      </div>
      {o.claim ? (
        <div className="grid gap-0.5 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs leading-5 text-amber-900">
          <b className="font-semibold">{claimText(w, o.claim)}</b>
          <span className="break-words">{o.claim.reason}</span>
        </div>
      ) : null}
      {admin && o.verified === 0 && o.settledMs ? (
        <Alert status="danger">
          {w(
            "账务核验未通过。请先核对凭证与用量，期间仍可增加冻结。",
            "Verification failed. Check the journal and usage. Protective holds remain available.",
          )}
        </Alert>
      ) : null}
      {o.blocked ? (
        <Alert status="warning">
          {labels[o.blocked] ?? o.blocked}
          {o.blockedSince ? (
            <>
              {" "}
              · {w("首次受阻", "Since")} {date(o.blockedSince)}
            </>
          ) : null}
          {o.retryMs ? (
            <>
              {" "}
              · {w("下次重试", "Next retry")} {date(o.retryMs)}
            </>
          ) : null}
        </Alert>
      ) : null}
      {admin && o.reviewHistory?.length ? (
        <details className="rounded-xl border border-slate-300 p-3 text-sm">
          <summary className="cursor-pointer font-medium">
            {w("复核记录", "Review history")} · {o.reviewHistory.length}
          </summary>
          <ol className="mt-2 divide-y divide-slate-200">
            {o.reviewHistory.map(({ action, details, actor, at }, index) => {
              const key = details.action ?? action;
              const text = details.note ?? details.reason ?? details.disposition;
              return (
                <li key={index} className="grid gap-1 break-words py-2">
                  <span>
                    {labels[key] ?? key} {details.kind ? " · " + (labels[details.kind] ?? details.kind) : ""}
                  </span>
                  {text ? <span>{action === "usage_exception" ? (labels[text] ?? text) : text}</span> : null}
                  <span className={muted}>
                    {date(at)} · {actor}
                  </span>
                </li>
              );
            })}
          </ol>
        </details>
      ) : null}
      {o.exception ? (
        <Alert status={o.exception.closedMs ? "success" : "warning"}>
          {labels[o.exception.reason] ?? o.exception.reason} ·{" "}
          {o.exception.disposition ?? w("待核查，未自动补偿", "Review pending, no automatic compensation")}
        </Alert>
      ) : null}
      {o.restrictions?.map((h) => (
        <div key={h.id} className="break-words rounded-lg border border-slate-300 p-3 text-sm">
          <b>{h.kind === "claim" ? w("争议冻结", "Dispute hold") : (labels[h.kind] ?? h.kind)}</b> ·{" "}
          {h.kind === "legacy" || h.kind === "evidence" ? (labels[h.reason] ?? h.reason) : h.reason} ·{" "}
          {w("复核期限", "Review by")} {date(h.reviewMs)}
        </div>
      ))}
      {usage.length ? (
        <section aria-labelledby="tm-usage" className="grid gap-2">
          <h3 id="tm-usage" className={heading}>
            {w("Token 用量", "Token usage")}
            {estimated(o) ? <span className="ml-1.5 text-slate-600">{w("估算", "Estimate")}</span> : null}
          </h3>
          <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
            {usage.map(([k, v]) => (
              <div key={k} className="min-w-0 rounded-xl border border-slate-300 px-3 py-2">
                <dt className="truncate text-xs text-slate-600">{labels[k] ?? k}</dt>
                <dd className="break-all font-semibold tabular-nums">{v.toLocaleString()}</dd>
              </div>
            ))}
          </dl>
          {estimated(o) && o.referenceId ? (
            <p className={muted}>
              {(o.stopRule ?? o.rule) === 2
                ? w(
                    "按最近 7 天可比实付、本次估算和停止费上限中的最低值收费。",
                    "Charged the minimum of the comparable payment within seven days, the estimate and the stop cap.",
                  )
                : w(
                    "应收金额取本次估算与参考订单实付中的较高者。",
                    "The amount due is the higher of the estimate and the payment on the reference order.",
                  )}
            </p>
          ) : null}
        </section>
      ) : null}
      <DetailRows>
        <DetailDisclosure
          icon={ReceiptText}
          title={w("计费明细", "Billing")}
          hint={o.settledMs ? w("结算于", "Settled") + " " + date(o.settledMs) : w("尚未结算", "Not settled yet")}
        >
          <dl className="mb-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5">
            {billing.map(([k, v]) =>
              v ? (
                <React.Fragment key={k}>
                  <dt className="text-slate-600">{k}</dt>
                  <dd className="break-all text-right tabular-nums">{v}</dd>
                </React.Fragment>
              ) : null,
            )}
          </dl>
          <p className={muted}>
            {w("下单时单价", "Prices when ordered")} · {o.price.priceKey}
          </p>
          <Tariff price={o.price.price} ppm={o.price.coefficientPpm} />
        </DetailDisclosure>
        <DetailDisclosure icon={Fingerprint} title={w("订单编号", "Order IDs")} hint={o.id}>
          <div className="grid gap-3">
            <CopyValue label={w("订单 ID", "Order ID")} value={o.id} />
            {o.referenceId ? <CopyValue label={w("参考订单", "Reference order")} value={o.referenceId} /> : null}
            {o.shareId ? <CopyValue label="Share ID" value={o.shareId} /> : null}
            {o.seller ? <CopyValue label={w("卖家 ID", "Seller ID")} value={o.seller} /> : null}
            {o.buyer ? <CopyValue label={w("买家 ID", "Buyer ID")} value={o.buyer} /> : null}
          </div>
        </DetailDisclosure>
        {o.trace?.length ? (
          <DetailDisclosure
            icon={ListChecks}
            title={w("执行记录", "Attempts")}
            hint={o.trace.length + " " + w("次尝试", "attempts")}
          >
            <ol className="grid gap-2">
              {o.trace.map((t, i) => (
                <li key={t.id} className="break-all rounded-lg border border-slate-300 bg-slate-50 px-3 py-2">
                  {i + 1}. {labels[t.result] || t.result || "—"} · HTTP {t.http ?? "—"}
                  {t.scheduleRevision != null && (
                    <div className={"mt-1 grid gap-0.5 tabular-nums " + muted}>
                      <p>
                        {w("时段版本", "Hours revision")} {t.scheduleRevision} · {w("有效区间", "Window")}{" "}
                        {t.windowStartMs ? new Date(t.windowStartMs).toISOString() : "—"} –{" "}
                        {t.windowEndMs ? new Date(t.windowEndMs).toISOString() : "—"}
                      </p>
                      <p>
                        {w("许可签发", "Permitted")} {t.permitMs ? new Date(t.permitMs).toISOString() : "—"} ·{" "}
                        {w("最晚开始", "Start before")}{" "}
                        {t.permitDeadlineMs ? new Date(t.permitDeadlineMs).toISOString() : "—"}
                      </p>
                    </div>
                  )}
                  {t.decision ? (
                    <div className={"mt-1 grid gap-1 break-normal tabular-nums " + muted}>
                      <p className="font-medium text-slate-900">
                        {t.verification
                          ? w("核验", "Review") + " #" + t.verification
                          : t.supplier && providerName(t.supplier, w)}{" "}
                        × {multiple(t.decision.coefficientPpm)}
                        {" · "}
                        {labels[t.decision.reason] ?? t.decision.reason}
                        {t.decision.sticky && t.decision.reason !== "session" ? " · " + w("会话命中", "Sticky") : ""}
                      </p>
                      <p>
                        {w("候选 Share", "Offers")} {t.decision.offered} · {w("可选池", "Eligible pools")}{" "}
                        {t.decision.eligiblePools}
                        {" · "}
                        {w("模型在途", "Model active")} {t.decision.modelActive}
                        {" · "}
                        {w("池在途", "Pool active")} {t.decision.poolActive}/{t.decision.capacity ?? "—"}
                      </p>
                      {Object.keys(t.decision.rejected).length ? (
                        <p>
                          {Object.entries(t.decision.rejected)
                            .map(
                              ([kind, n]) =>
                                ((
                                  ({
                                    blocked: w("已屏蔽", "Blocked"),
                                    tried: w("已尝试", "Tried"),
                                    price: w("超限价", "Above cap"),
                                    cooldown: w("冷却", "Cooling"),
                                    busy: w("已满", "Busy"),
                                    seller: w("卖家不可用", "Seller unavailable"),
                                  }) as Record<string, string>
                                )[kind] ?? kind) +
                                " " +
                                n,
                            )
                            .join(" · ")}
                        </p>
                      ) : null}
                      <p>
                        {w("等待", "Wait")} {t.decision.waitedMs} ms
                        {t.outputMs
                          ? " · " + w("首次输出", "First output") + " " + (t.outputMs - t.startedMs) + " ms"
                          : ""}
                        {t.finishedMs
                          ? " · " + w("总耗时", "Elapsed") + " " + (t.finishedMs - t.startedMs) + " ms"
                          : ""}
                      </p>
                      <p>
                        {labels[t.decision.policy] ?? t.decision.policy}
                        {t.decision.pressure ? " · " + w("接近满载", "Near capacity") : ""}
                        {t.decision.shadowDiffers
                          ? " · " + w("负载均衡会改变选择", "Load balancing changes the choice")
                          : ""}
                        {t.decision.qualityDiffers
                          ? " · " + w("质量调节会改变选择", "Quality adjustment changes the choice")
                          : ""}
                        {t.effect && t.effect !== "success"
                          ? " · " + w("影响", "Effect") + " " + (labels[t.effect] ?? t.effect)
                          : ""}
                        {t.retryAtMs ? " · " + w("最早重试", "Retry from") + " " + date(t.retryAtMs) : ""}
                        {t.retrySafe != null
                          ? " · " + (t.retrySafe ? w("可安全换池", "Safe to switch") : w("禁止重放", "No replay"))
                          : ""}
                      </p>
                    </div>
                  ) : null}
                  <p className={muted}>{t.id}</p>
                  <p className={muted}>
                    Share · {t.shareId} · {w("用量版本", "Usage revision")} {t.revision ?? "—"}
                  </p>
                </li>
              ))}
            </ol>
          </DetailDisclosure>
        ) : null}
      </DetailRows>
    </Dialog>
  );
}
function Scheduling({ version }: { version: number }) {
  const w = useWords();
  const [open, setOpen] = React.useState(false);
  const { data, loading, error } = useData<SchedulingStats>(open ? "admin/scheduling" : null, version);
  return (
    <details className={panel + " text-sm"} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer font-medium">
        {w("全站调度 · 过去 24 小时", "Market routing · last 24 hours")}
        {data ? ` · ${data.orders} ${w("单", "orders")} · ${data.attempts} ${w("次尝试", "attempts")}` : null}
      </summary>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {loading && !data ? <p className={muted}>{w("正在汇总…", "Loading…")}</p> : null}
      {data ? <SchedulingMetrics stats={data} /> : null}
    </details>
  );
}

function SchedulingMetrics({ stats: s }: { stats: SchedulingStats }) {
  const w = useWords();
  const labels = names(w);
  const ratio = (n: number, total: number) => (total ? ((100 * n) / total).toFixed(1) + "%" : "—");
  const metrics = [
    [w("首试成功", "First attempt success"), ratio(s.firstSuccess, s.finished)],
    [w("换池挽回", "Retry success"), ratio(s.rescued, s.retried)],
    [w("订单最终成功", "Final success"), ratio(s.successful, s.finished)],
    [w("高于最低倍率成交", "Above lowest price"), ratio(s.higher, s.successful)],
    [w("首次输出 P95", "First output P95"), s.firstOutputP95 == null ? "—" : s.firstOutputP95 + " ms"],
    [w("会话复用", "Session reuse"), ratio(s.sticky, s.attempts)],
    [w("均衡改变选择", "Balancing differences"), ratio(s.different, s.attempts)],
    [w("质量调节改变选择", "Quality differences"), ratio(s.qualityDifferent, s.attempts)],
    [w("容量拒绝", "Capacity refusals"), s.busy],
    [w("流式传输异常", "Stream errors"), ratio(s.streamErrors, s.streams)],
    [w("短暂等待订单", "Orders queued"), s.waited],
    [w("平均等待", "Mean wait"), s.meanWaitMs == null ? "—" : s.meanWaitMs + " ms"],
    [w("无供给未建单", "No supply before admission"), s.unavailable],
    [w("超限价未建单", "Above cap before admission"), s.capped],
    [w("最大单池流量占比", "Top pool share"), ratio(s.topPool ?? 0, s.attempts)],
    [w("最大卖家流量占比", "Top seller share"), ratio(s.topSeller ?? 0, s.attempts)],
  ];
  return (
    <>
      <dl className="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
        {metrics.map(([label, value]) => (
          <div key={label}>
            <dt className={muted}>{label}</dt>
            <dd className="font-medium tabular-nums">{value}</dd>
          </div>
        ))}
      </dl>
      <p className={"mt-3 " + muted}>
        {w(
          "成功率按已结束订单计算。均衡与质量差异仅比较选择，未额外发起请求。",
          "Success rates cover finished orders. Choice comparisons send no extra requests.",
        )}
      </p>
      {s.failures.length ? (
        <div className="mt-3">
          <p className="font-medium">{w("按实际尝试归因的主要故障", "Top failures by attempted supplier")}</p>
          <ul className="mt-1 grid gap-1">
            {s.failures.map((f) => (
              <li
                key={JSON.stringify([f.model, f.supplier, f.effect, f.reason])}
                className="flex flex-wrap justify-between gap-x-2"
              >
                <span className="break-all">
                  {providerName(f.supplier, w)} · {f.model} · {labels[f.reason] ?? f.reason} ·{" "}
                  {labels[f.effect] ?? f.effect}
                </span>
                <span className="tabular-nums">{f.count}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </>
  );
}

function Changes({ events, labels }: { events: NonNullable<Ledger["events"]>; labels: Record<string, string> }) {
  const w = useWords();
  return (
    <details className={panel + " text-sm"}>
      <summary className="cursor-pointer font-medium">
        {w("操作记录", "Activity log")} · {events.length}
      </summary>
      {events.map((e, i) => (
        <details key={i} className="mt-3 break-all border-t border-slate-200 pt-2">
          <summary className="cursor-pointer">
            {date(e.at)} · {labels[e.action] ?? e.action}
            {e.action === "settings" ? "" : " · " + e.subject}
          </summary>
          <div className={muted}>{e.actor}</div>
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap text-xs">{JSON.stringify(e.details, null, 2)}</pre>
        </details>
      ))}
    </details>
  );
}
