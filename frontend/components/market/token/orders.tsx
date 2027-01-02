"use client";
import * as React from "react";
import { outputCost, priceBadge, rate } from "./pricing";
import { ApiError } from "@/lib/api";
import { roundWalletUnits } from "@/lib/market-wallet-money";
import { Alert, Button } from "@heroui/react";
import {
  ArrowLeft,
  CalendarDays,
  ChevronRight,
  CircleMinus,
  Coins,
  Fingerprint,
  History,
  Hourglass,
  ListChecks,
  ReceiptText,
  Route,
  Search,
  ShieldAlert,
  Table2,
  Wallet,
} from "lucide-react";
import { ClaimFields, ClaimPolicy, ClaimRecord, ClaimStatus, type Feedback, type Problem } from "../claims";
import { AccountNotice } from "../account-notice";
import { loaded, useMissing } from "../personal-link";
import { CompactSelect } from "@/components/common/compact-select";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { RentalStat, StatusChip } from "@/components/dashboard/share-market/rental-ui";
import { SellBalanceLink } from "@/components/market/seller-steps";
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
  modelName,
  money,
  money2,
  providerName,
  muted,
  requestText,
  sum,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type KeyInfo,
  type Ledger,
  type Spend,
  type Order,
  type SchedulingStats,
} from "./common";
import { AvoidedSellers, OrderSeller } from "./avoided-sellers";
import { reportedOutputRow } from "./bill";
import { BillTable } from "./bill-table";
import { apiNames } from "./endpoints";
import { ModelTotals, OrderTable } from "./order-table";
import { ConversationTable } from "./conversation-table";
import {
  closeConversation,
  conversationText,
  openConversation,
  readMode,
  saveMode,
  usageMode,
  type Conversation,
  type UsageMode,
} from "./conversation";
import { claimText, codesLike, estimated, keyText, names, net, TONES } from "./order-text";
import { PlanAdviceStrip } from "./plan-advice-strip";
import { timingText } from "./speed";
import { seriesOf, trend } from "./trend";
import { UsageChart } from "./usage-chart";

const STATUSES = [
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
];

export type Operation = {
  claim?: Feedback;
  rule?: number;
  trial?: boolean;
  expectedRevision?: number;
  holdId?: string;
  action: string;
  subject: string;
  label: string;
  kind?: string;
  /** What is about to change, in words. */
  about?: string;
  /** What happens to it. */
  hint?: string;
};

export function PendingEarnings({ rows }: { rows?: Ledger["summary"] }) {
  const w = useWords();
  const pending = rows && sum(rows, "pendingUnits");
  return (
    <RentalStat
      icon={Hourglass}
      label={w("待到账", "Pending")}
      value={pending === undefined ? "—" : money2(pending)}
      exact={pending === undefined ? undefined : money(pending)}
      hint={w("成交 7 天后入钱包", "Paid after 7 days")}
    >
      {rows?.some((row) => row.firstSaleMs || BigInt(row.pendingUnits) > 0n || BigInt(row.monthUnits) > 0n) && <SellBalanceLink />}
    </RentalStat>
  );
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

/** `status` also takes one of the flags below. */
const FILTERS = { search: "", model: "", key: "", status: "" };
/** What the owner should look into. The API has a switch for each. */
const FLAGS = ["shortfall", "mismatch", "claimed"] as const;
type Flag = (typeof FLAGS)[number];

/** Typing settles for a moment before it becomes a request. */
function useSettled<T>(value: T, ms = 400) {
  const [settled, set] = React.useState(value);
  React.useEffect(() => {
    const timer = window.setTimeout(() => set(value), ms);
    return () => window.clearTimeout(timer);
  }, [value, ms]);
  return settled;
}

export function Orders({
  mode,
  back,
  keyId,
  user = "",
  initialConversation = "",
  spend,
  pause,
  receipt,
  dismissReceipt,
  version,
  refresh,
}: {
  /** Show one API key's orders first. */
  keyId: string;
  user?: string;
  initialConversation?: string;
  spend?: Spend;
  pause?: string;
  receipt: string;
  dismissReceipt: () => void;
  version: number;
  refresh: () => void;
} & ({ mode: "audit" | "usage"; back?: never } | { mode: "earnings"; back: () => void })) {
  const w = useWords(),
    labels = names(w);
  const admin = mode === "audit";
  const seller = mode === "earnings";
  const buyer = mode === "usage";
  const { locale } = useLocaleText();
  const [filters, setFilters] = React.useState({ ...FILTERS, key: keyId });
  const [offset, setOffset] = React.useState(0);
  const [selected, setSelected] = React.useState(receipt);
  const [preferred, setPreferred] = React.useState<UsageMode>(() => (buyer ? readMode(user) : "requests"));
  const [session, setSession] = React.useState(buyer && !receipt ? initialConversation : "");
  const [cursors, setCursors] = React.useState<string[]>([]);
  const origin = React.useRef<{ id: string; y: number; filters: typeof FILTERS } | null>(null);
  const grouped = buyer && !session && usageMode(preferred, receipt, filters.search, filters.status) === "conversations";
  const change = (next: Partial<typeof FILTERS>) => {
    setFilters((old) => ({ ...old, ...next }));
    setOffset(0);
    if (buyer && !session) setCursors([]);
  };
  const choose = (view: UsageMode) => {
    setPreferred(view);
    saveMode(user, view);
    if (view === "conversations") {
      if (receipt) dismissReceipt();
      change({ search: "", status: "" });
    }
    setOffset(0);
  };
  const enter = (row: Conversation) => {
    origin.current = { id: row.id, y: window.scrollY, filters };
    openConversation(row.id);
    setSession(row.id);
    setOffset(0);
  };
  const leave = React.useCallback(() => {
    setSession("");
    setSelected("");
    setOffset(0);
    setFilters(origin.current?.filters ?? FILTERS);
    setPreferred("conversations");
  }, []);
  React.useEffect(() => {
    if (!buyer) return;
    const restore = () => {
      const p = new URLSearchParams(location.search);
      if (p.get("view") !== "usage") return;
      const next = p.get("conversation");
      if (next) {
        setSession(next);
        setOffset(0);
      } else if (session) leave();
    };
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  }, [buyer, session, leave]);
  const search = useSettled(filters.search.trim());
  const query = React.useMemo(() => {
    const p = new URLSearchParams();
    const { model, key, status } = filters;
    for (const [name, value] of Object.entries({ model, key })) if (value) p.set(name, value);
    if (grouped) return p.toString();
    if (session) p.set("session", session);
    if (status)
      p.set(
        ...(((FLAGS as readonly string[]).includes(status) ? [status, "true"] : ["status", status]) as [
          string,
          string,
        ]),
      );
    if (search) p.set(admin ? "q" : "id", search);
    // Failures are shown by name, so look them up by name too.
    const codes = admin && search.length > 1 ? codesLike(names(w), search) : [];
    if (codes.length) p.set("codes", codes.join());
    return p.toString();
  }, [admin, filters, grouped, session, search, w]);
  const filtered = Object.values(filters).some((v) => v.trim());
  const select = (id: string) => {
    if (receipt && receipt !== id) dismissReceipt();
    setSelected(id);
  };
  const [op, act] = React.useState<Operation>();
  const waiting = buyer && !grouped && filters.search.trim() !== search;
  const path = admin ? "admin/orders" : seller ? "me/earnings" : "me/orders";
  const ledger = path + (grouped ? "?summaryOnly=true&" : "?offset=" + offset + "&") + query;
  const res = useData<Ledger>(waiting ? null : ledger, version, 30000);
  const before = cursors.at(-1);
  const conversations = useData<{ items: Conversation[]; hasMore: boolean }>(
    grouped ? "me/conversations?" + query + (before ? "&before=" + encodeURIComponent(before) : "") : null,
    version,
    30000,
  );
  const backButton = React.useRef<HTMLButtonElement>(null);
  React.useLayoutEffect(() => {
    if (session) {
      backButton.current?.focus({ preventScroll: true });
      backButton.current?.scrollIntoView({ block: "nearest" });
    } else if (origin.current && conversations.data) {
      const { id, y } = origin.current;
      const frame = requestAnimationFrame(() => {
        document.getElementById("tm-conversation-" + id)?.focus({ preventScroll: true });
        window.scrollTo(0, y);
        origin.current = null;
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [session, conversations.data]);
  // The page stays in place while a new filter loads.
  const [last, keep] = React.useState<Ledger>();
  React.useEffect(() => {
    if (res.data) keep(res.data);
  }, [res.data]);
  const data = res.data ?? (res.loading || waiting ? last : undefined);
  const detail = session && data?.conversation?.id === session
    ? conversationText(data.conversation, w, locale, filters.model) : undefined;
  const page = grouped ? cursors.length : offset / 50;
  const more = grouped ? conversations.data?.hasMore : data?.hasMore;
  const paginate = (forward: boolean) => {
    if (!grouped) setOffset(offset + (forward ? 50 : -50));
    else if (!forward) setCursors(cursors.slice(0, -1));
    else {
      const end = conversations.data?.items.at(-1);
      if (end) setCursors([...cursors, end.lastMs + "-" + end.id]);
    }
  };
  const rows = data?.summary ?? [],
    listed = data?.items.find((o) => o.id === selected);
  // Keep the full ledger behind the dialog, even if the target is
  // older than the first page. Use the same role as the ledger.
  const lookup = useData<Ledger>(
    !seller && receipt && receipt === selected && data && !listed
      ? (admin ? "admin/orders?id=" : "me/orders?id=") + encodeURIComponent(receipt)
      : null,
    version,
    30000,
  );
  const keys = useData<{ items: KeyInfo[] }>(admin || seller ? null : "me/keys", version);
  const order = listed ?? lookup.data?.items[0];
  const missingOrder = useMissing(receipt, order ? false : loaded(res, lookup) ? true : undefined)
    && w("当前账号未找到该订单。", "Order not found for this account.");
  const today = requestText(
    w,
    rows.reduce((n, r) => n + r.todayRequests, 0),
  );
  const disputed = sum(rows, "disputedUnits");
  const short = sum(rows, "shortfallUnits");
  const series = React.useMemo(() => seriesOf(data?.summary ?? []), [data?.summary]);
  const days = React.useMemo(
    () => (data?.day === undefined ? undefined : trend(data.daily ?? [], data.day, series)),
    [data?.daily, data?.day, series],
  );
  // The financial summary omits trials, but these are still filterable requests.
  const modelIds = new Set(rows.map((r) => r.model));
  if (buyer) {
    if (filters.model) modelIds.add(filters.model);
    for (const row of conversations.data?.items ?? []) for (const id of row.models) modelIds.add(id);
    for (const row of data?.items ?? []) modelIds.add(row.model);
  }
  const models = [...modelIds].sort((a, b) => modelName(a).localeCompare(modelName(b)));
  const key = keys.data?.items.find((k) => k.id === filters.key);
  const keyName = filters.key === "web" ? w("网页体验", "Web preview") : key?.label;
  const hints: Record<Flag, [string, string]> = {
    shortfall: [
      w("短收", "Shortfall"),
      w("买家余额不足，实收低于应收。", "The buyer ran out of balance, so less was collected than due."),
    ],
    mismatch: [
      w("账差", "Mismatch"),
      w(
        "已结算，但尚未通过对账或有未关闭的账务异常。",
        "Settled, but not reconciled or with an open accounting issue.",
      ),
    ],
    claimed: [
      w("待处理争议", "Open dispute"),
      w(
        "买家已提交争议，尚未结案。请到风控页复核。",
        "A buyer filed a dispute that is still open. Review it under Risk.",
      ),
    ],
  };
  return (
    <div className="grid min-w-0 gap-5">
      <div className="flex flex-wrap items-center gap-2">
        {back ? (
          <SellingTabs earnings choose={(earnings) => !earnings && back()} />
        ) : (
          <h3 className={heading}>{admin ? w("全站概览", "Overview") : w("消费概览", "Overview")}</h3>
        )}
        <span className={"ml-auto " + muted}>{w("按 UTC 日期统计", "Days in UTC")}</span>
        <MarketRefreshButton busy={res.loading || conversations.loading} onRefresh={refresh} />
      </div>
      {res.error || lookup.error ? <Alert status="danger">{res.error || lookup.error}</Alert> : null}
      {keys.error && <Alert status="warning">{keys.error}</Alert>}
      {missingOrder && (admin ? <Alert status="warning">{missingOrder}</Alert> : <AccountNotice missing={missingOrder} />)}
      {data?.claimSlots === 0 ? (
        <Alert status="warning">
          {w(
            "已有 5 笔争议待处理，结案后可继续提交。",
            "Five disputes are open. You may file again when a case closes.",
          )}
        </Alert>
      ) : null}
      {buyer && (pause ? (
        <Alert status="warning">{pause}</Alert>
      ) : spend && spend.level !== "ok" ? (
        <LowBalance view="usage" spend={spend} />
      ) : !spend && data?.wallet && BigInt(data.wallet.availableUnits) < 864000n ? (
        <LowBalance view="usage" shortfall={(864000n - BigInt(data.wallet.availableUnits)).toString()} />
      ) : null)}
      {!admin && !seller ? <PlanAdviceStrip version={version} /> : null}
      {data ? (
        <>
          <dl className="grid min-w-0 grid-cols-2 gap-2 lg:grid-cols-4">
            <RentalStat
              icon={Coins}
              label={seller ? w("今日净收益", "Net today") : w("今日实付", "Paid today")}
              value={money2(sum(rows, "todayUnits"))}
              exact={money(sum(rows, "todayUnits"))}
              hint={today}
            />
            <RentalStat
              icon={CalendarDays}
              label={seller ? w("本月净收益", "Net this month") : w("本月实付", "Paid this month")}
              value={money2(sum(rows, "monthUnits"))}
              exact={money(sum(rows, "monthUnits"))}
            />
            {seller ? (
              <PendingEarnings rows={rows} />
            ) : (
              <RentalStat
                icon={Hourglass}
                label={w("在途冻结", "Held for orders")}
                value={money2(sum(rows, "heldUnits"))}
                exact={money(sum(rows, "heldUnits"))}
                hint={w("进行中的请求", "Requests in progress")}
              />
            )}
            {data.wallet ? (
              <RentalStat
                icon={Wallet}
                label={w("可用余额", "Available")}
                value={roundWalletUnits(data.wallet.availableUnits, 2, "down")}
                exact={money(data.wallet.availableUnits)}
              />
            ) : (
              <RentalStat
                icon={CircleMinus}
                label={w("累计短收", "Total shortfall")}
                value={money2(short)}
                exact={money(short)}
                hint={w("买家余额不足未收", "Buyers ran out of balance")}
              />
            )}
            {(admin || seller) && disputed > 0n ? (
              <RentalStat
                icon={ShieldAlert}
                label={w("收益冻结", "Payout on hold")}
                value={money2(disputed)}
                exact={money(disputed)}
              />
            ) : null}
          </dl>
          {days && rows.length ? (
            <UsageChart
              days={days}
              series={series}
              model={filters.model}
              choose={(model) => change({ model })}
              label={seller ? w("净收益", "Net income") : w("实付", "Paid")}
              note={filters.key ? "· " + (keyName ?? w("所选 Key", "selected key")) : undefined}
            />
          ) : null}
          {rows.length ? (
            <DetailRows>
              <DetailDisclosure
                icon={Table2}
                title={w("按模型汇总", "By model")}
                hint={rows.length + w(" 项 · 请求、成功率、缓存命中", " rows · requests, success, cache hits")}
              >
                <ModelTotals rows={rows} mode={mode} names={data.names} />
              </DetailDisclosure>
            </DetailRows>
          ) : null}
        </>
      ) : null}
      <section aria-labelledby="tm-orders" className="grid min-w-0 gap-3 border-t border-slate-200 pt-5">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3 id="tm-orders" className={buyer && !session ? heading : heading + " mr-auto"}>
            {admin ? w("全站订单", "All orders") : seller ? w("接单记录", "Orders received") : w("用量记录", "Usage history")}
          </h3>
          {buyer && !session && (
            <div role="group" aria-label={w("查看方式", "Group usage")} className="mr-auto flex min-w-0 gap-1 overflow-x-auto">
              <button type="button" aria-pressed={grouped} className={tab(grouped)} onClick={() => choose("conversations")}>
                {w("按对话", "By conversation")}
              </button>
              <button type="button" aria-pressed={!grouped} className={tab(!grouped)} onClick={() => choose("requests")}>
                {w("按请求", "By request")}
              </button>
            </div>
          )}
          <div className="flex min-w-0 flex-wrap items-center gap-2 max-sm:w-full">
            <CompactSelect
              className="max-sm:flex-1 max-sm:basis-[30%]"
              ariaLabel={w("模型", "Model")}
              value={filters.model}
              onChange={(model) => change({ model })}
              options={[
                { value: "", label: w("所有模型", "All models") },
                ...models.map((id) => ({ value: id, label: modelName(id) })),
              ]}
            />
            {!admin && !seller ? (
              <CompactSelect
                className="max-sm:flex-1 max-sm:basis-[30%]"
                ariaLabel="API Key"
                value={filters.key}
                onChange={(id) => change({ key: id })}
                options={[
                  { value: "", label: w("所有 Key", "All keys") },
                  ...(filters.key && filters.key !== "web" && !key
                    ? [
                        {
                          value: filters.key,
                          label: keys.loading ? "…" : w("所选 Key 不在列表中", "Selected key is not listed"),
                        },
                      ]
                    : []),
                  ...(keys.data?.items.map((k) => ({ value: k.id, label: k.label + " …" + k.suffix })) ?? []),
                  { value: "web", label: w("网页体验", "Web preview") },
                ]}
              />
            ) : null}
            <CompactSelect
              className="max-sm:flex-1 max-sm:basis-[30%]"
              ariaLabel={w("状态", "Status")}
              value={filters.status}
              onChange={(status) => change({ status })}
              options={[
                { value: "", label: w("所有状态", "All statuses") },
                ...(admin
                  ? FLAGS.map((flag) => ({
                      value: flag,
                      label: hints[flag][0],
                      summarizeContent: true,
                      content: (
                        <span className="grid min-w-0 max-w-64 gap-0.5">
                          <span className="flex items-center gap-1.5 text-xs font-medium text-amber-800">
                            <span aria-hidden className="size-1.5 rounded-full bg-amber-500" />
                            {hints[flag][0]}
                          </span>
                          <span className="whitespace-normal text-[11px] leading-4 text-slate-600">
                            {hints[flag][1]}
                          </span>
                        </span>
                      ),
                    }))
                  : []),
                ...STATUSES.map((s) => ({ value: s, label: labels[s] })),
              ]}
            />
            <label
              className="flex h-9 min-w-0 items-center gap-1.5 rounded-lg border border-input bg-white px-2.5 focus-within:ring-2 focus-within:ring-inset focus-within:ring-ring max-sm:flex-1 max-sm:basis-full sm:w-36 data-[wide=true]:sm:w-60"
              data-wide={admin}
            >
              <Search aria-hidden className="size-3.5 shrink-0 text-slate-500" />
              <input
                type="search"
                className="min-w-0 flex-1 bg-transparent text-xs outline-none"
                aria-label={admin ? w("搜索订单", "Search orders") : w("订单 ID", "Order ID")}
                placeholder={admin ? w("订单 ID、邮箱或故障", "Order ID, email or failure") : w("订单 ID", "Order ID")}
                value={filters.search}
                onChange={(e) => change({ search: e.target.value })}
              />
            </label>
            {filtered ? (
              <Button
                size="sm"
                className="h-9"
                variant="ghost"
                onPress={() => change(FILTERS)}
              >
                {w("清空筛选", "Clear filters")}
              </Button>
            ) : null}
          </div>
        </div>
        {session && (
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              className="h-9"
              ref={backButton}
              onPress={() => closeConversation(session, leave)}
            >
              <ArrowLeft aria-hidden className="size-4" />{w("返回", "Back")}
            </Button>
            <span className="min-w-0 text-sm font-medium tabular-nums text-slate-900">
              {detail?.summary ?? w("这次对话", "Conversation")}
              {detail?.note && <small className="ml-2 text-xs font-normal text-slate-600">{detail.note}</small>}
            </span>
          </div>
        )}
        {conversations.error && <Alert status="danger">{conversations.error}</Alert>}
        {grouped ? (
          conversations.data?.items.length ? (
            <ConversationTable items={conversations.data.items} keys={keys.data?.items} model={filters.model} select={enter} />
          ) : conversations.data ? (
            <Empty>{filtered ? w("没有符合筛选条件的对话", "No conversations match your filters") : w("暂无对话", "No conversations")}</Empty>
          ) : null
        ) : data?.items.length ? (
          <OrderTable
            items={data.items}
            mode={mode}
            labels={labels}
            names={data.names}
            stale={!res.data}
            select={select}
          />
        ) : res.data ? (
          <Empty>
            {filtered ? w("没有符合筛选条件的订单", "No orders match your filters") : w("暂无订单", "No orders")}
          </Empty>
        ) : null}
        {page || more ? (
          <div className="flex items-center justify-end gap-2">
            <span className={"mr-1 tabular-nums " + muted}>
              {w("第 ", "Page ")}
              {page + 1}
              {w(" 页", "")}
            </span>
            <Button
              size="sm"
              className="h-9"
              variant="outline"
              isDisabled={page === 0}
              onPress={() => paginate(false)}
            >
              {w("上一页", "Previous")}
            </Button>
            <Button
              size="sm"
              className="h-9"
              variant="outline"
              isDisabled={!more}
              onPress={() => paginate(true)}
            >
              {w("下一页", "Next")}
            </Button>
          </div>
        ) : null}
      </section>
      {admin ? (
        <DetailRows>
          {data?.events?.length ? <Changes events={data.events} labels={labels} names={data.names} /> : null}
        </DetailRows>
      ) : null}
      {buyer ? <AvoidedSellers version={version} refresh={refresh} /> : null}
      {op ? (
        <OperationDialog
          op={op}
          close={() => act(undefined)}
          stale={refresh}
          done={() => {
            act(undefined);
            if (op.action !== "claim") select("");
            refresh();
          }}
        />
      ) : order ? (
        <Details o={order} seller={seller} admin={admin} names={data?.names} prompt={act} refresh={refresh} close={() => select("")} />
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
  const { t } = useLocaleText();
  const [problem, choose] = React.useState<Problem>("unavailable");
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
        await api("me/orders/" + op.subject + "/dispute", "POST", { problem, reason: reason.trim() });
      } else if (op.action === "withdraw") {
        await api("me/claims/" + op.subject, "POST", { action: "withdraw" });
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
      subtitle={op.about ?? op.subject}
      footer={
        <Button
          className="h-11"
          variant="primary"
          isDisabled={busy || (op.action === "claim"
            ? problem === "other" && [...reason.trim()].length < 5
            : !["cancel", "withdraw"].includes(op.action) && !reason.trim())}
          onPress={commit}
        >
          {op.label}
        </Button>
      }
    >
      {op.action !== "claim" && <p>
        {op.action === "cancel"
          ? op.trial
            ? w("只扣已用的试用额度，钱包不扣款。", "Only your free trial is used. No wallet charge.")
            : op.rule === 2
            ? w(
                "按输入和已收到的输出收费，最多 $0.10。还没有输出时免费。",
                "You pay for the input and the output received, up to $0.10. Before any output it is free.",
              )
            : w(
                "停止后按已用内容估算，输入按未缓存价计算。同一 Key 或网页体验在相同供应商、模型和单价下的最近正常实付更高时，按该金额收费。",
                "You pay the higher of estimated usage (uncached input) and the last successful payment for this key or web trial with the same supplier, model and rates.",
              )
          : op.action === "withdraw" ? t("market.claim.withdrawConfirm")
            : op.action === "refunded"
              ? w(
                  "全额退回买家钱包并终止此订单的所有收益冻结。",
                  "Return the full payment to the buyer and end all payout holds on this order.",
                )
              : op.action === "dismiss_claim"
                ? w("关闭争议并解除本案冻结，其他冻结继续有效。", "Close the dispute and release only its own hold.")
                : (op.hint ?? w("操作会写入审计记录。", "This action will be audited."))}
      </p>}
      {op.claim && <ClaimRecord claim={op.claim} />}
      {op.action === "dismiss_claim" && <p className={muted}>{t("market.claim.reviewNote")}</p>}
      {op.action === "claim" ? (
        <ClaimFields problem={problem} choose={choose} reason={reason} edit={setReason} />
      ) : !["cancel", "withdraw"].includes(op.action) && (
        <textarea
          className={field + " min-h-24 py-2"}
          aria-label={w("原因", "Reason")}
          placeholder={w("填写原因", "Reason required")}
          value={reason}
          maxLength={160}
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
  names: people,
  prompt,
  refresh,
  close,
}: {
  o: Order;
  admin: boolean;
  seller: boolean;
  names?: Ledger["names"];
  prompt: (op: Operation) => void;
  /** Reload the page behind after the buyer stops using a seller. */
  refresh?: () => void;
  close: () => void;
}) {
  const w = useWords(),
    labels = names(w);
  const { t } = useLocaleText();
  labels.usage_input_high = t("market.usage.input");
  labels.usage_output_high = t("market.usage.output");
  labels.usage_high = t("market.usage.both");
  // Filled in after the page rendered; the server checks the deadline again.
  const [openedAt] = React.useState(() => Date.now());
  const billing = [
    ...(o.evidence && !o.evidence.shadow
      ? [
          [
            w("用量来源", "Evidence"),
            o.evidence.source === "client" ? w("Client 回执", "Client receipt") : (labels[o.evidence.source] ?? "—"),
          ],
          ...reportedOutputRow(w, o),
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
    ...((seller || admin) && o.trialValueUnits == null
      ? [
          [w("收益状态", "Payout"), labels[o.payout ?? ""]],
          [w("预计到账", "Scheduled payout"), o.unlockMs ? date(o.unlockMs) : ""],
        ]
      : []),
    ...(o.ceilingPpm ? [[w("本单最高价格", "Order price cap"), priceBadge(o.ceilingPpm, w)]] : []),
    ...(o.lowestCost != null
      ? BigInt(o.lowestCost) < outputCost(o.price)
        ? [[w("输出单价（每百万 Token）", "Output per 1M tokens"), rate(o.lowestCost, 1) + " → " + rate(outputCost(o.price).toString(), 1)]]
        : []
      : o.lowestPpm && o.lowestPpm < o.price.coefficientPpm
      ? [
          [
            w("低价池暂不可用", "Lower price unavailable"),
            priceBadge(o.lowestPpm, w) + " → " + priceBadge(o.price.coefficientPpm, w),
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
        actions.push({
          action: "disputed",
          subject: o.id,
          label: w("冻结争议款", "Hold for dispute"),
          hint: w("争议结案前，这笔收益不会到账。", "The payout waits until the dispute is closed."),
        });
      if (!holds.some((h) => h.kind === "risk"))
        actions.push({
          action: "risk_hold",
          subject: o.id,
          label: w("风控冻结", "Risk hold"),
          hint: w("收益暂不到账，直到你手动解除。", "The payout waits until you release it."),
        });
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
    for (const [kind, id, label, hint] of [
      [
        "share",
        o.shareId,
        w("暂停供给", "Block Share"),
        w("只停这个 Share 接新单。", "Only this Share stops taking orders."),
      ],
      [
        "seller",
        o.seller,
        w("暂停卖家", "Block seller"),
        w("此人的所有 Share 停止接新单。", "All Shares of this seller stop taking orders."),
      ],
      [
        "buyer",
        o.buyer,
        w("暂停买家", "Block buyer"),
        w("此人不能再发起新请求。", "This buyer cannot send new requests."),
      ],
    ] as const) {
      if (id) actions.push({ action: "block", subject: id, about: people?.[id] ?? id, label, kind, hint });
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
  if (!seller && !admin && o.allowedActions?.includes("withdraw"))
    actions.push({ action: "withdraw", subject: o.id, label: t("market.claim.withdraw") });
  const available = actions.filter(
    (a) => a.action === "block" || !o.allowedActions || o.allowedActions.includes(a.action),
  );
  // Rulings close a case and stay in the footer. Precautions need a word of explanation.
  const isPrecaution = (a: Operation) => ["disputed", "risk_hold", "block"].includes(a.action);
  const rulings = available.filter((a) => !isPrecaution(a));
  const precautions = available.filter(isPrecaution);
  const ask = (a: Operation) =>
    prompt({
      about: modelName(o.model) + " · " + date(o.startedMs) + " · " + net(o, seller),
      ...a,
      claim: admin && ["dismiss_claim", "refunded"].includes(a.action) ? o.claim : undefined,
      expectedRevision: o.revision,
      rule: o.stopRule ?? o.rule,
      trial: o.trialValueUnits != null,
    });
  return (
    <Dialog
      title={modelName(o.model) + " · " + apiNames[o.api ?? "responses"]}
      subtitle={date(o.startedMs)}
      close={close}
      footer={
        rulings.length ? (
          <div className="flex flex-wrap justify-end gap-2">
            {rulings.map((a) => (
              <Button key={a.label} className="h-11" variant="outline" onPress={() => ask(a)}>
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
          {o.trialValueUnits != null
            ? seller ? w("试用 · 无收入", "Trial · No income") : w("试用", "Trial")
            : seller ? w("净收益", "Net income") : w("实付", "Paid")}
          {o.trialValueUnits != null && o.settledMs ? w(` · 原价 ${money(o.trialValueUnits)}，由卖家承担`, ` · Original price ${money(o.trialValueUnits)}, covered by the seller`) : ""}
          {o.reason && o.reason !== "completed" ? " · " + (labels[o.reason] ?? o.reason) : ""}
          {o.payout === "refunded" ? " · " + labels.refunded : ""}
        </p>
        {!admin && !seller && o.timing && (
          <dl className={"flex items-baseline gap-2 " + muted}>
            <dt className="shrink-0">{t("market.token.elapsed")}</dt>
            <dd className="min-w-0 font-medium tabular-nums text-slate-900">{timingText(t, o)}</dd>
          </dl>
        )}
      </div>
      {o.claim ? (
        <div className="grid gap-0.5 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-xs leading-5 text-amber-900">
          <b className="font-semibold [overflow-wrap:anywhere]"><ClaimStatus claim={o.claim} fallback={claimText(w, o.claim)} /></b>
          <ClaimRecord claim={o.claim} />
          {!admin && <ClaimPolicy claim={o.claim} />}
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
      {!admin && !seller ? <OrderSeller o={o} refresh={refresh} /> : null}
      <BillTable o={o} seller={seller} admin={admin}>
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
      </BillTable>
      <DetailRows>
        {precautions.length ? (
          <DetailDisclosure
            icon={ShieldAlert}
            title={w("更多处理", "More actions")}
            hint={
              precautions.some((a) => a.action !== "block")
                ? w("冻结收益、暂停交易方", "Hold the payout or block a party")
                : w("暂停交易方", "Block a party")
            }
          >
            <ul className="divide-y divide-slate-200 border-t border-slate-200">
              {precautions.map((a) => (
                <li key={a.label} className="flex min-w-0 items-center gap-3 py-2.5 last:pb-0">
                  <span className="grid min-w-0 flex-1 text-xs leading-5 text-slate-600">
                    <span className="truncate font-medium text-slate-900">
                      {a.about ?? w("这笔订单的收益", "Payout of this order")}
                    </span>
                    <span>{a.hint}</span>
                  </span>
                  <Button size="sm" className="h-9 shrink-0" variant="outline" onPress={() => ask(a)}>
                    {a.label}
                  </Button>
                </li>
              ))}
            </ul>
          </DetailDisclosure>
        ) : null}
        {admin && o.reviewHistory?.length ? (
          <DetailDisclosure
            icon={History}
            title={w("复核记录", "Review history")}
            hint={o.reviewHistory.length + w(" 条", " entries")}
          >
            <ol className="divide-y divide-slate-200 text-sm">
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
          </DetailDisclosure>
        ) : null}
        <DetailDisclosure
          icon={ReceiptText}
          title={w("结算记录", "Settlement")}
          hint={o.settledMs ? w("结算于", "Settled") + " " + date(o.settledMs) : w("尚未结算", "Not settled yet")}
        >
          <dl className="mb-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5">
            {billing.map(([k, v]) =>
              v ? (
                <React.Fragment key={k}>
                  <dt className="text-slate-600">{k}</dt>
                  <dd className="break-words text-right tabular-nums">{v}</dd>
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
                        {priceBadge(t.decision.coefficientPpm, w)}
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
export function Scheduling({ version }: { version: number }) {
  const w = useWords();
  const [open, setOpen] = React.useState(false);
  const { data, loading, error } = useData<SchedulingStats>(open ? "admin/scheduling" : null, version);
  return (
    <DetailDisclosure
      icon={Route}
      title={w("全站调度", "Market routing")}
      hint={
        w("过去 24 小时", "Last 24 hours") +
        (data ? ` · ${data.orders} ${w("单", "orders")} · ${data.attempts} ${w("次尝试", "attempts")}` : "")
      }
      onToggle={setOpen}
    >
      <div className="text-sm">
        {error ? <Alert status="danger">{error}</Alert> : null}
        {loading && !data ? <p className={muted}>{w("正在汇总…", "Loading…")}</p> : null}
        {data ? <SchedulingMetrics stats={data} /> : null}
      </div>
    </DetailDisclosure>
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
    [w("高于最低价成交", "Above lowest price"), ratio(s.higher, s.sales ?? s.successful)],
    [w("首次输出 P95", "First output P95"), s.firstOutputP95 == null ? "—" : s.firstOutputP95 + " ms"],
    [w("会话复用", "Session reuse"), ratio(s.sticky, s.attempts)],
    [w("均衡改变选择", "Balancing differences"), ratio(s.different, s.attempts)],
    [w("质量调节改变选择", "Quality differences"), ratio(s.qualityDifferent, s.attempts)],
    [w("派单后容量拒绝", "Capacity refusals after dispatch"), s.capacityRefusals],
    [w("流式传输异常", "Stream errors"), ratio(s.streamErrors, s.streams)],
    [w("等待过的订单", "Orders that waited"), s.waited],
    [w("平均等待", "Mean wait"), s.meanWaitMs == null ? "—" : s.meanWaitMs + " ms"],
    [w("暂不可用未建单", "Unavailable before admission"), s.unavailable],
    [w("其中卖家全忙", "Unavailable because all sellers were busy"), s.busy],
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
                <span className="min-w-0 break-words">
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

function Changes({
  events,
  labels,
  names,
}: {
  events: NonNullable<Ledger["events"]>;
  labels: Record<string, string>;
  names?: Record<string, string>;
}) {
  const w = useWords();
  return (
    <DetailDisclosure
      icon={History}
      title={w("操作记录", "Activity log")}
      hint={w("最近 ", "Latest ") + events.length + w(" 条", "")}
    >
      <ul className="divide-y divide-slate-200 text-sm">
        {events.map((e, i) => (
          <li key={i}>
            <details className="group/event">
              <summary className="flex min-h-9 cursor-pointer list-none items-center gap-3 rounded-md py-1.5 outline-none hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
                <span className="w-28 shrink-0 text-xs tabular-nums text-slate-600">{date(e.at)}</span>
                <span className="shrink-0 font-medium text-slate-900">{labels[e.action] ?? e.action}</span>
                <span className="min-w-0 flex-1 truncate text-xs text-slate-600">
                  {e.action === "settings" ? "" : (names?.[e.subject] ?? e.subject)}
                </span>
                <ChevronRight
                  aria-hidden
                  className="size-4 shrink-0 text-slate-400 transition-transform group-open/event:rotate-90 motion-reduce:transition-none"
                />
              </summary>
              <div className={"break-all pb-2 " + muted}>
                {e.actor}
                {e.action === "settings" ? "" : " · " + e.subject}
                <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded-lg bg-slate-50 p-2 text-xs">
                  {JSON.stringify(e.details, null, 2)}
                </pre>
              </div>
            </details>
          </li>
        ))}
      </ul>
    </DetailDisclosure>
  );
}
