"use client";
import { MoneyError } from "@/components/wallet/money-error";
import * as React from "react";
import { Button, Modal } from "@heroui/react";
import {
  ExpandableRecordTable,
  type RecordTableColumn,
} from "@/components/common/expandable-record-table";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import {
  faceLabel,
  money,
  plainAmount,
  voucherPriceLine,
  voucherNow,
  voucherEvidenceHint,
  voucherOrderLane,
  voucherOrderNext,
  voucherRead,
  voucherRecovery,
  voucherReopenReason,
  voucherSellerWait,
  voucherWaiting,
  voucherWithdrawal,
  type Order,
  type OrderDetail,
  type OrderEvent,
  type VoucherCommand,
  type VoucherPage,
  type VoucherWaiting,
} from "@/lib/market-vouchers";
import { Search, X } from "lucide-react";
import { cn } from "@/lib/utils";
import {
  actionButton,
  CopyButton,
  Count,
  emptyState,
  errorLine,
  field,
  heading,
  PageEnd,
  runOrderWrite,
  type OrderWrite,
  useStatus,
  useVText,
  useVoucherList,
  useVoucherErrorText,
  type Actions,
} from "./voucher-controls";
import { readOrderRedeemable, redeemVoucherCardsQuietly } from "./voucher-redeem";
import { BuyerRecord, canAppeal, canReportReversal, decisionWait, OrderNote, ReversalActions, ReversalReport, VoucherDispute } from "./voucher-dispute";

const reversalOpen = (o: Order) => o.state === "delivered" && o.stage === "handler";

export { voucherWaiting, type VoucherWaiting };

export function VoucherOrders({
  work,
  admin = false,
  casesOnly = false,
  role,
  hideEmpty = false,
  initialId = "",
  onSelect,
  onInventory,
  onOtherRole,
  onWaiting,
  children,
}: {
  work: Actions;
  admin?: boolean;
  casesOnly?: boolean;
  /** The caller's side to list: "buyer" in the shop's Mine, "seller" in Selling. */
  role?: "buyer" | "seller";
  /** Render nothing while the list is empty and no order or filter is open. */
  hideEmpty?: boolean;
  initialId?: string;
  onSelect?: (id: string) => void;
  onInventory?: (orderId: string) => void;
  /** An opened order (say, from a link) belongs to the caller's other side. */
  onOtherRole?: (role: "buyer" | "seller", id: string) => void;
  /** Each read of the newest page (unsearched) reports what waits on `role`,
   * so the page's badges need no second read of the same orders. */
  onWaiting?: (waiting: VoucherWaiting | null) => void;
  /**
   * Rendered between the orders that need the caller and the rest, which
   * then become a later section (Selling: the inventory sits there).
   */
  children?: (hasOrders: boolean | undefined) => React.ReactNode;
}) {
  const t = useVText(),
    status = useStatus();
  const { t: translate } = useLocaleText();
  // Two tables can be mounted at once (Mine and Selling); ids stay unique.
  const ids = React.useId();
  const allId = `${ids}-all`,
    attentionId = `${ids}-attention`,
    handlerId = `${ids}-handler`,
    lateId = `${ids}-late`,
    restId = `${ids}-rest`;
  const [query, setQuery] = React.useState(""),
    [search, setSearch] = React.useState(""),
    [id, setId] = React.useState(initialId);
  // A late report moves the row to another table and remounts its detail.
  const [lateResult, setLateResult] = React.useState<{ id: string; reason: string }>();
  // A stale write can move the row between tables. Keep its text across remounts.
  const [draft, setDraft] = React.useState<{ id: string; note: string }>();
  // Typing settles for 300ms before the list reloads.
  React.useEffect(() => {
    const timer = window.setTimeout(() => setSearch(query.trim()), 300);
    return () => window.clearTimeout(timer);
  }, [query]);
  const list = useVoucherList<Order>(
    casesOnly ? "cases" : "orders",
    work,
    search,
    admin,
    "",
    admin ? "" : role,
  );
  const select = (key: string | null) => {
    const value = key ?? "";
    setId(value);
    onSelect?.(value);
  };
  const report = React.useRef(onWaiting);
  report.current = onWaiting;
  const firstPage = list.first as VoucherPage<Order> | null;
  // Past the first page a pulse no longer rereads the list, and a search
  // narrows it: either way the badge needs its own read (`null`).
  const paged = !!firstPage && list.items.length > firstPage.items.length;
  React.useEffect(() => {
    if (!role || admin || casesOnly) return;
    if (search || paged) report.current?.(null);
    else if (firstPage) report.current?.(voucherWaiting(firstPage.items, role));
  }, [firstPage, search, paged, role, admin, casesOnly]);
  React.useEffect(() => {
    setId(initialId);
  }, [initialId]);
  const detail = useOrderDetail(id, admin, work);
  const { order = null, error = "" } = detail.read ?? {};
  const otherRole =
    !admin && role && order && order.role !== role && order.role !== "handler"
      ? order.role
      : null;
  const otherRoleRef = React.useRef(onOtherRole);
  otherRoleRef.current = onOtherRole;
  React.useEffect(() => {
    if (otherRole) otherRoleRef.current?.(otherRole, id);
  }, [id, otherRole]);

  // A linked order can be outside the loaded pages, search, or case list.
  const inList = list.items.some((item) => item.id === id);
  const opened = otherRole ? null : order;
  // Details poll and can move between tables. Refresh once per credited order.
  const notified = React.useRef(new Set<string>());
  const creditedId = !admin && opened?.role === "buyer" && opened.deposit && (opened.depositedMinor ?? 0) > 0
    ? opened.id : null;
  React.useEffect(() => {
    if (!creditedId || !work.actor || notified.current.has(creditedId)) return;
    notified.current.add(creditedId);
    notifyMarketBalanceChanged(work.actor);
  }, [creditedId, work.actor]);
  const rows = opened
    ? inList
      ? list.items.map((item) => item.id === id && item.version <= opened.version ? opened : item)
      : [opened, ...list.items]
    : list.items;
  // Orders waiting on this user come first: a buyer who still has to pay, a
  // seller who has to check a payment (overdue ones marked). Disputes an
  // independent handler decides and late payments under review follow in
  // their own groups. Handlers see every case as theirs, ungrouped.
  const lane = (o: Order) => (admin ? null : voucherOrderLane(o));
  const needsMe = (o: Order) => {
    const at = lane(o);
    return at === "pay" || at === "check";
  };
  const attention = rows.filter(needsMe);
  const withHandler = rows.filter((o) => lane(o) === "handler");
  const lateReview = rows.filter((o) => lane(o) === "late");
  const rest = rows.filter((o) => lane(o) === null);
  const grouped = rows.length - rest.length > 0;
  const title = casesOnly
    ? t("Cases", "争议案件")
    : role === "buyer"
      ? t("My orders", "我的订单")
      : role === "seller"
        ? t("Sales orders", "卖出订单")
        : t("Orders", "交易订单");
  const attentionTitle =
    role === "buyer"
      ? t("Waiting for your payment", "待你付款")
      : role === "seller"
        ? t("Check the payment", "待你确认收款")
        : t("Needs you", "待你处理");
  const restTitle = t("Other orders", "其他订单");
  const handlerTitle = t("With an independent handler", "待独立处理人");
  const lateTitle = t("Late payment review", "迟付核对");
  const empty = !list.loading && !rows.length && !list.error && !id;
  const hidden = hideEmpty && empty && !query;
  if (hidden && children === undefined) return null;

  const columns: RecordTableColumn<Order>[] = [
    {
      id: "order",
      header: t("Order", "订单"),
      cell: (o) => (
        <div className="grid min-w-0 gap-0.5">
          <span className="font-semibold tabular-nums text-slate-900">
            {faceLabel(o.faceMinor)} × {o.quantity}
            {!admin && !role ? (
              <span className="ml-1.5 text-xs font-normal text-slate-500">
                {o.role === "buyer"
                  ? t("Buying", "买入")
                  : t("Selling", "卖出")}
              </span>
            ) : null}
          </span>
          <span title={o.id} className="truncate font-mono text-xs text-slate-500">
            {o.id.slice(-8)}
          </span>
        </div>
      ),
    },
    {
      id: "state",
      header: t("Status", "状态"),
      className: role === "buyer" ? "w-24 sm:w-52 lg:w-72" : "w-24 sm:w-32",
      cell: (o) => {
        const wait = !admin && o.id !== opened?.id && voucherSellerWait(o, translate);
        const label = status(o.reopenedAs ? "reopened" : o.state);
        return (
          <div className={cn("text-xs leading-4 sm:text-sm sm:leading-5",
            needsMe(o) ? "font-medium text-amber-700" : "text-slate-600",
          )}>
            <span className="line-clamp-2" title={label}>{label}</span>
            {reversalOpen(o) && (
              <span className="block text-xs font-semibold text-amber-800">{t("Payment reversal", "付款撤回")}</span>
            )}
            {admin && o.appealPending && (
              <span className="block text-xs font-semibold text-amber-700">{t("Buyer appeal", "买家申诉")}</span>
            )}
            {!admin && (o.sellerOverdue ?? o.stage === "seller_overdue") ? (
              <span className="block text-xs font-semibold text-rose-700">
                {t("Overdue", "已逾期")}
              </span>
            ) : null}
            {wait ? <span className="hidden text-xs tabular-nums sm:block">{wait}</span> : null}
          </div>
        );
      },
    },
    {
      id: "price",
      header: t("Offline total", "线下总价"),
      className: "w-24 text-right sm:w-28",
      cell: (o) => (
        <span className="block whitespace-nowrap text-xs tabular-nums sm:text-sm">
          {money(o.priceMinor * o.quantity, o.currency)}
        </span>
      ),
    },
    {
      id: "created",
      header: t("Ordered at", "下单时间"),
      minWidth: "md",
      className: "w-40",
      cell: (o) => (
        <time dateTime={o.createdAt} className="text-xs text-slate-600">
          {new Date(o.createdAt).toLocaleString()}
        </time>
      ),
    },
  ];
  const table = (items: Order[], label: string) => (
    <ExpandableRecordTable
      rows={items}
      rowKey={(item) => item.id}
      rowLabel={(item) => t(`order ${item.id.slice(-8)}`, `订单 ${item.id.slice(-8)}`)}
      ariaLabel={label}
      columns={columns}
      expandedRow={{ key: id || null, onChange: select }}
      focusKey={id}
      renderDetail={(item) => (
        <OrderView
          key={item.id}
          id={item.id}
          note={draft?.id === item.id ? draft.note : ""}
          setNote={(note) => setDraft({ id: item.id, note })}
          order={opened && opened.version >= item.version ? opened : null}
          error={error}
          onRetry={detail.retry}
          onSelect={select}
          lateReason={lateResult?.id === item.id ? lateResult.reason : undefined}
          onReport={(reason) => setLateResult({ id: item.id, reason })}
          work={work}
          admin={admin}
          onInventory={onInventory}
        />
      )}
    />
  );
  const linkStatus = id && !inList && !order && (
    error ? (
      <div role="alert" className={cn(errorLine, "flex flex-wrap items-center justify-between gap-2")}>
        <MoneyError>{error}</MoneyError>
        <div className="flex flex-wrap gap-2">
          <Button size="sm" variant="outline" className={actionButton} onPress={detail.retry}>
            {t("Retry", "重试")}
          </Button>
          <Button size="sm" variant="ghost" className={actionButton} onPress={() => select(null)}>
            {t("Close", "关闭")}
          </Button>
        </div>
      </div>
    ) : !list.loading && (
      <p role="status" className="text-sm text-slate-500">
        {t("Loading order…", "正在加载订单…")}
      </p>
    )
  );
  const toolbar = (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <h2 id={allId} className={heading}>
        {title}
        {/* With a lane above, this toolbar heads the other orders only. */}
        <Count
          value={
            list.next
              ? 0
              : children !== undefined
                ? rows.length - attention.length
                : list.items.length
          }
        />
      </h2>
      <label className="ml-auto flex h-9 w-56 min-w-0 shrink grow items-center gap-1.5 rounded-md border border-input bg-white px-2.5 text-sm shadow-sm hover:border-slate-400 focus-within:outline focus-within:outline-2 focus-within:outline-offset-[-2px] focus-within:outline-ring sm:grow-0">
        <Search className="size-3.5 shrink-0 text-slate-400" aria-hidden />
        <span className="sr-only">
          {t("Find order, reference or card", "查找订单号、付款备注或卡号")}
        </span>
        <input
          className="min-w-0 flex-1 bg-transparent text-xs outline-none focus-visible:outline-none"
          value={query}
          maxLength={100}
          placeholder={t("Order, reference or card", "订单号、付款备注或卡号")}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query ? (
          <button
            type="button"
            aria-label={t("Clear search", "清除搜索")}
            className="grid size-6 shrink-0 place-items-center rounded text-slate-400 hover:text-slate-700 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            onClick={() => setQuery("")}
          >
            <X className="size-3.5" aria-hidden />
          </button>
        ) : null}
      </label>
    </div>
  );
  const attentionLane = attention.length ? (
    <section aria-labelledby={attentionId} className="grid gap-2">
      <h3
        id={attentionId}
        className={cn(heading, "text-amber-700")}
      >
        {attentionTitle}
        <Count
          value={list.next ? 0 : attention.length}
          className="text-amber-600"
        />
      </h3>
      {table(attention, attentionTitle)}
    </section>
  ) : null;
  /** A group of orders that wait on someone else, under its own heading. */
  const group = (items: Order[], headingId: string, label: string) =>
    items.length ? (
      <section aria-labelledby={headingId} className="grid gap-2">
        <h3 id={headingId} className={heading}>
          {label}
          <Count value={list.next ? 0 : items.length} />
        </h3>
        {table(items, label)}
      </section>
    ) : null;
  const pendingGroups =
    withHandler.length || lateReview.length ? (
      <>
        {group(withHandler, handlerId, handlerTitle)}
        {group(lateReview, lateId, lateTitle)}
      </>
    ) : null;
  /** The rest after the pending groups; titled only when groups sit above. */
  const restGroup = (divided: boolean) =>
    rest.length ? (
      <section
        aria-labelledby={grouped ? restId : allId}
        className={cn(
          "grid min-w-0 gap-2",
          divided && grouped && "border-t border-slate-200 pt-5",
        )}
      >
        {grouped ? (
          <h3 id={restId} className={heading}>
            {restTitle}
            <Count value={list.next ? 0 : rest.length} />
          </h3>
        ) : null}
        {table(rest, grouped ? restTitle : title)}
      </section>
    ) : null;
  const emptyNote = empty && (
    <div className={emptyState}>
      <p>
        {search
          ? t("No matching orders.", "没有符合条件的订单。")
          : role === "buyer"
            ? t(
                "No orders yet. Pick a card above to buy.",
                "还没有买入订单。在「全部」里挑一张卡密下单即可。",
              )
            : t("No orders yet.", "还没有订单。")}
      </p>
    </div>
  );
  if (children !== undefined)
    return (
      <div className="grid min-w-0 gap-5">
        {attentionLane}
        {children(query || search || id || list.error || rows.length ? true : firstPage ? false : undefined)}
        {hidden ? null : (
          <section
            aria-labelledby={allId}
            className="grid gap-2 border-t border-slate-200 pt-5"
          >
            {toolbar}
            {linkStatus}
            {pendingGroups}
            {pendingGroups ? restGroup(false) : table(rest, title)}
            {emptyNote}
            {!rest.length && !pendingGroups && attention.length > 0 && !list.loading ? (
              <p className="text-sm text-slate-500">
                {t(
                  "Every order is waiting on you above.",
                  "所有订单都在上方待处理。",
                )}
              </p>
            ) : null}
            <PageEnd list={list} />
          </section>
        )}
      </div>
    );
  return (
    <div className="grid min-w-0 gap-4">
      {toolbar}
      {linkStatus}
      {attentionLane}
      {pendingGroups ? (
        <div
          className={cn(
            "grid min-w-0 gap-4",
            attention.length > 0 && "border-t border-slate-200 pt-5",
          )}
        >
          {pendingGroups}
        </div>
      ) : null}
      {restGroup(true)}
      {emptyNote}
      <PageEnd list={list} />
    </div>
  );
}

/** Keep one authorized detail read alive as the selected row moves between
 * tables. It rereads after every write and every 12s while the page is
 * visible, holding (like the list pulse) while a write runs or a dialog is
 * open. A transient failure keeps the last good order on screen. */
function useOrderDetail(
  id: string,
  admin: boolean,
  work: Pick<Actions, "revision" | "busy" | "claimed">,
) {
  const { revision } = work;
  const errorText = useVoucherErrorText();
  const held = React.useRef(false);
  held.current = work.busy || work.claimed;
  const [nonce, setNonce] = React.useState(0);
  const [read, setRead] = React.useState<{
    id: string;
    admin: boolean;
    order: OrderDetail | null;
    error: string;
  } | null>(null);
  React.useEffect(() => {
    setRead((current) =>
      current?.id === id && current.admin === admin ? current : null,
    );
    if (!id) return;
    let live = true;
    let sequence = 0;
    const load = async () => {
      const request = ++sequence;
      try {
        const order = await voucherRead<OrderDetail>("order", { id }, admin);
        if (live && request === sequence)
          setRead({ id, admin, order, error: "" });
      } catch (e) {
        if (!live || request !== sequence) return;
        const denied = e instanceof ApiError && [401, 403, 404].includes(e.status);
        setRead((current) => ({
          id,
          admin,
          order: !denied && current?.id === id && current.admin === admin
            ? current.order
            : null,
          error: errorText(e),
        }));
      }
    };
    void load();
    const timer = setInterval(() => {
      if (document.visibilityState === "visible" && !held.current) void load();
    }, 12000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [id, admin, revision, nonce, errorText]);
  return {
    read: read?.id === id && read.admin === admin ? read : null,
    retry: () => setNonce((n) => n + 1),
  };
}

/** Saves the shown image as it is. The name carries only the order's tail. */
function saveQr(qr: string, orderId: string) {
  const link = document.createElement("a");
  link.href = qr;
  link.download = `payment-qr-${orderId.slice(-8)}.${qr.startsWith("data:image/jpeg") ? "jpg" : "png"}`;
  link.click();
}

/** Time left to pay, as m:ss (h:mm:ss past an hour). */
function countdown(ms: number) {
  const total = Math.max(0, Math.ceil(ms / 1000));
  const h = Math.floor(total / 3600),
    m = Math.floor((total % 3600) / 60),
    s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

export function VoucherDeposit({ order, redeemable }: {
  order: Pick<OrderDetail, "deposit" | "depositedMinor" | "state" | "lateState">;
  redeemable: boolean;
}) {
  const { t } = useLocaleText();
  if (!order.deposit) return null;
  if (order.state !== "delivered") {
    return ["awaiting_payment", "paid", "disputed"].includes(order.state) || order.lateState === "open"
      ? <p className="text-xs text-slate-600">{t("walletVoucher.deposit.pending")}</p> : null;
  }
  if (order.depositedMinor && order.depositedMinor > 0) {
    return (
      <p role="status" className="flex min-w-0 flex-wrap items-center gap-x-3 text-sm font-medium text-emerald-800">
        {t("walletVoucher.deposit.credited", { amount: money(order.depositedMinor) })}
        <a href="/account/wallet/" className="inline-flex h-9 items-center underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
          {t("walletVoucher.deposit.viewBalance")}
        </a>
      </p>
    );
  }
  return redeemable ? <p role="status" className="text-sm text-amber-800">{t("walletVoucher.deposit.failed")}</p> : null;
}

function OrderView({
  id,
  note,
  setNote,
  order,
  error,
  onRetry,
  onSelect,
  lateReason,
  onReport,
  work,
  admin,
  onInventory,
}: {
  id: string;
  note: string;
  setNote: (note: string) => void;
  order: OrderDetail | null;
  /** The last read failed; `order` (if any) is the last good one. */
  error: string;
  onRetry: () => void;
  onSelect: (id: string) => void;
  lateReason?: string;
  onReport: (reason: string) => void;
  work: Actions;
  admin: boolean;
  onInventory?: (orderId: string) => void;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  const errorText = useVoucherErrorText();
  const [showHistory, setShowHistory] = React.useState(false);
  const [withdrawVersion, setWithdrawVersion] = React.useState<number | null>(null);
  const hintId = React.useId(), checkId = React.useId(), waitId = React.useId();
  const [target, setTarget] = React.useState<"buyer" | "seller" | "both">("both");
  const [question, setQuestion] = React.useState("");
  const [checkedVersion, setCheckedVersion] = React.useState<number | null>(null),
    [clock, setClock] = React.useState(voucherNow);
  React.useEffect(() => {
    const tick = setInterval(() => setClock(voucherNow()), 1000);
    return () => clearInterval(tick);
  }, []);
  // A failed write on this order shows here, not at the top of the page.
  const scope = `order:${id}`;
  const recovery = !admin && order ? voucherRecovery(order, clock) : null;
  const writeError = work.errorScope === scope ? work.error : "";
  const write = (command: OrderWrite) => runOrderWrite(
    work.run, command, command.action === "ask" ? setQuestion : setNote,
    (result) => {
      setCheckedVersion(null);
      if (command.action !== "order") return;
      if (result.id !== id) onSelect(result.id);
      else if (command.operation === "late" || command.operation === "paid") {
        const reason = result.reopenReason ?? recovery?.reason;
        if (reason) onReport(reason);
      }
    }, onRetry,
  );
  const handle = (
    operation: Extract<VoucherCommand, { action: "order" }>["operation"],
  ) => {
    if (order)
      void write({
        action: "order",
        orderId: id,
        version: order.version,
        operation,
        note: operation === "withdraw" || operation === "reversalSettled" ? undefined : note.trim() || undefined,
      });
  };
  const resolve = (
    decision: Extract<VoucherCommand, { action: "resolve" }>["decision"],
  ) => {
    if (order)
      void write({
        action: "resolve",
        orderId: id,
        version: order.version,
        decision,
        reason: note.trim(),
      });
  };
  const redeemableOrder = !admin && order?.role === "buyer" && order.state === "delivered" &&
    !(order.deposit && (order.depositedMinor ?? 0) > 0);
  const [orderRedeemable, setOrderRedeemable] = React.useState<{ count: number; minor: number } | null>(null);
  React.useEffect(() => {
    setOrderRedeemable(null);
    if (!redeemableOrder) return;
    let live = true;
    void readOrderRedeemable(id)
      .then((value) => { if (live) setOrderRedeemable(value); })
      .catch(() => undefined);
    return () => { live = false; };
  }, [id, redeemableOrder, work.revision]);
  const redeemOrder = async () => {
    if (!orderRedeemable?.count || work.busy) return;
    try {
      const result = await redeemVoucherCardsQuietly({ query: { search: id }, run: work.run });
      if (!result.cards) return;
      setOrderRedeemable({ count: 0, minor: 0 });
      work.refresh();
      if (work.actor) notifyMarketBalanceChanged(work.actor);
    } catch (cause) {
      work.setError(errorText(cause));
    }
  };
  const readError = error ? (
    <div
      role="alert"
      className={cn(errorLine, "flex flex-wrap items-center justify-between gap-2")}
    >
      <MoneyError>{order ? t(`Could not refresh this order: ${error}`, `订单刷新失败：${error}`) : error}</MoneyError>
      <Button size="sm" variant="outline" className={actionButton} onPress={onRetry}>
        {t("Retry", "重试")}
      </Button>
    </div>
  ) : null;
  if (!order)
    return (
      readError ?? (
        <p role="status" className="text-sm text-slate-500">
          {t("Loading order…", "正在加载订单…")}
        </p>
      )
    );
  const buyer = order.role === "buyer",
    seller = order.role === "seller",
    awaiting = order.state === "awaiting_payment";
  const deadline = Date.parse(order.deadline);
  const reviewable = ["paid", "disputed"].includes(order.state);
  const late = order.lateState === "open";
  const reversal = reversalOpen(order);
  const mayReport = !admin && canReportReversal(order, clock);
  const independent = admin && order.role === "handler";
  const openCase = independent && (order.state === "disputed" || late || reversal);
  const mayAppeal = !admin && canAppeal(order);
  const showNote = admin ? openCase || (independent && order.restricted) : reviewable || late || reversal || mayAppeal;
  const wait = decisionWait(order.dispute, t);
  const history = independent && order.history;
  const next = !admin && !reversal && voucherOrderNext(order, voucherSellerWait(order, translate), t);
  const withdrawal = !admin && voucherWithdrawal(order, clock, t);
  const hint = voucherEvidenceHint(buyer, t);
  const checked = checkedVersion === order.version;
  // A failed refresh leaves the last good order: acting on it is safe, as
  // every write carries its version and a stale one is refused.
  const confirmed = checked && !work.busy;
  return (
    <article className="grid min-w-0 grid-cols-1 gap-3 wrap-anywhere">
      {readError}
      <dl className="grid min-w-0 grid-cols-2 gap-3 sm:grid-cols-3">
        <div>
          <dt className="text-xs text-slate-500">
            {t("Wallet value", "可兑余额")}
          </dt>
          <dd className="font-semibold tabular-nums text-slate-900">
            {money(order.faceMinor * order.quantity)}
          </dd>
        </div>
        <div>
          <dt className="text-xs text-slate-500">
            {t("Offline payment", "线下应付")}
          </dt>
          <dd className="font-semibold tabular-nums text-slate-900">
            {money(order.priceMinor * order.quantity, order.currency)}
          </dd>
          {order.multiplierBps !== null ? (
            <dd className="text-xs tabular-nums text-slate-500">
              {voucherPriceLine(order.multiplierBps, order.currency === "CNY" ? order.fxRateMicros : null, t)}
            </dd>
          ) : null}
        </div>
        <div>
          <dt className="text-xs text-slate-500">{t("Ordered at", "下单时间")}</dt>
          <dd className="text-sm text-slate-900">
            <time dateTime={order.createdAt}>{new Date(order.createdAt).toLocaleString()}</time>
          </dd>
        </div>
      </dl>
      <VoucherDispute order={order} t={t} />
      {next && (
        <p className="text-sm leading-5 tabular-nums text-slate-700">
          <strong className="me-2 font-semibold">{t("Next", "接下来")}</strong>{next}
        </p>
      )}
      <p className="break-all text-xs text-slate-500">
        {t("Order", "订单")} {id}
      </p>
      {[order.reopenedFrom, order.reopenedAs].map(linked => linked && (
        <Button key={linked} size="sm" variant="outline" className={cn(actionButton, "justify-self-start")}
          onPress={() => onSelect(linked)}>
          {order.reopenedAs === linked ? t("Restored order", "查看恢复订单") : t("Original order", "查看原订单")} {linked.slice(-8)}
        </Button>
      ))}
      {!order.instructions && !awaiting && (
        <p className="break-all text-xs text-slate-600">
          {t("Payment reference", "付款备注")} <span className="font-mono">{order.reference}</span>
        </p>
      )}
      {admin && order.parties && (
        <dl className="grid min-w-0 gap-1 text-sm text-slate-700 wrap-anywhere">
          <div>
            {t("Buyer", "买家")} · {order.parties.buyer}
            {history && <dd className="text-xs leading-5 tabular-nums text-slate-600">
              {t(`90 days: ${history.bought} purchases · 24 hours: ${history.unpaid} unpaid · Prior false or reversed payments: ${history.falsePayments}`,
                `近 90 天成交 ${history.bought} 笔 · 近 24 小时未付款 ${history.unpaid} 次 · 以往虚假付款或撤回 ${history.falsePayments} 次`)}
            </dd>}
          </div>
          <div>
            {t("Seller", "卖家")} · {order.parties.seller}
            {history && <dd className="text-xs leading-5 tabular-nums text-slate-600">
              {t(`90 days: ${history.sold} sales`, `近 90 天成交 ${history.sold} 笔`)}
              {history.onTimePercent != null && t(` · On time: ${Math.round(history.onTimePercent)}%`, ` · 按时交卡率 ${Math.round(history.onTimePercent)}%`)}
              {t(` · Prior awards to buyers: ${history.awardsToBuyer}`, ` · 以往判给买家 ${history.awardsToBuyer} 次`)}
            </dd>}
          </div>
        </dl>
      )}
      {admin && !independent && (
        <p className="text-sm text-slate-700">
          {t(
            "You are a participant. An independent handler reviews this order.",
            "你是本单当事人，须由独立处理人裁决。",
          )}
        </p>
      )}
      {late && (
        <p role="status" className="text-sm text-amber-800">
          {buyer ? t("Sent to the seller for review.", "已交给卖家核对。") : t("Late payment under review", "迟到付款正在核对")}
          {buyer && lateReason && <span className="block">{voucherReopenReason(lateReason, t)}</span>}
        </p>
      )}
      {awaiting && (
        <p className="flex flex-wrap items-baseline gap-x-2 text-sm text-slate-700">
          <span>
            {t("Pay by", "付款期限")} {new Date(deadline).toLocaleString()}
          </span>
          {clock < deadline ? (
            <span className="font-medium tabular-nums text-amber-700">
              {t(
                `${countdown(deadline - clock)} left`,
                `剩余 ${countdown(deadline - clock)}`,
              )}
            </span>
          ) : null}
        </p>
      )}
      {!admin && buyer && awaiting && order.noResolver ? (
        <p role="alert" className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800">
          {t(
            "Pause payment. This order has no independent dispute handler. If you have not paid, you can cancel without an unpaid-order record. If you already paid, declare it and keep your receipt.",
            "请暂缓转账。本单暂缺独立处理人。未付款可直接取消，不计入未付款记录。若已转账，请点击「我已付款」并保留凭证。",
          )}
        </p>
      ) : !admin && buyer && awaiting ? (
        <p className="text-xs leading-5 text-slate-500">
          {t(
            "Cancelling within 5 minutes of ordering is free. Later cancellations and expired orders count as unpaid; 5 within 24 hours pause buying for 3 hours.",
            "下单 5 分钟内取消不计入记录；之后取消或超时未付款计为未付款，24 小时内累计 5 笔将暂停下单 3 小时。",
          )}
        </p>
      ) : null}
      {awaiting && clock >= deadline && (
        <p
          role="status"
          className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-sm text-amber-800"
        >
          {clock <= deadline + 120000
            ? t(
                "Payment window closed. If you already sent payment, declare it now.",
                "付款窗口已关闭。如已转账，请立即声明付款。",
              )
            : t(
                "Releasing the order. You can restore it here in a minute or two.",
                "正在释放订单，一两分钟后可以在这里恢复。",
              )}
        </p>
      )}
      {order.instructions &&
        ((awaiting && clock < deadline && !order.noResolver) || reviewable || late || reversal) && (
          <section className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm text-slate-700">
            <h3 className="min-w-0 font-semibold text-slate-900">
              {awaiting
                ? t("Payment instructions", "本单转账资料")
                : t("Payment details on record", "下单时的收款资料")}{" "}
              · {order.method}
            </h3>
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <p className="min-w-0">
                {awaiting ? t("Amount to pay", "应付") : t("Order amount", "订单金额")}{" "}
                <span className="font-semibold tabular-nums text-slate-900">
                  {money(order.priceMinor * order.quantity, order.currency)}
                </span>
              </p>
              <CopyButton
                text={plainAmount(order.priceMinor * order.quantity)}
                label={t("Copy amount", "复制金额")}
              />
            </div>
            {order.qr && (
              <div className="grid min-w-0 grid-cols-1 justify-items-start gap-2">
                <img
                  alt={t("Order payment QR", "本单收款码")}
                  className="h-auto w-64 max-w-full rounded-md border border-slate-300 bg-white"
                  src={order.qr}
                />
                <Button
                  size="sm"
                  variant="outline"
                  className={actionButton}
                  onPress={() => saveQr(order.qr!, id)}
                >
                  {t("Save QR code", "保存收款码")}
                </Button>
                {awaiting && buyer && (
                  <p className="text-xs leading-5 text-slate-600">
                    {t(
                      "Paying on this phone? Save the code, then pick it from your album in Alipay or WeChat.",
                      "用手机付款时，先保存，再在支付宝或微信里从相册选图。",
                    )}
                  </p>
                )}
              </div>
            )}
            <div className="flex min-w-0 flex-wrap items-start justify-between gap-2">
              <p className="min-w-0 whitespace-pre-wrap break-words">
                {order.instructions}
              </p>
              <CopyButton
                text={order.instructions}
                label={t("Copy instructions", "复制说明")}
              />
            </div>
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <p className="min-w-0 break-all">
                {t("Payment reference", "付款备注")}{" "}
                <span className="font-mono font-medium text-slate-900">
                  {order.reference}
                </span>
              </p>
              <CopyButton
                text={order.reference}
                label={t("Copy reference", "复制备注")}
              />
            </div>
          </section>
        )}
      {!admin && buyer && <VoucherDeposit order={order} redeemable={!!orderRedeemable?.count} />}
      {!admin && buyer && order.state === "delivered" && (
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
          {redeemableOrder && orderRedeemable?.count ? (
            <>
              <Button
                size="sm"
                variant="primary"
                className={cn(actionButton, "justify-self-start")}
                isDisabled={work.busy}
                onPress={() => void redeemOrder()}
              >
                {t(`Redeem all to balance (${money(orderRedeemable.minor)})`, `全部兑换到余额（${money(orderRedeemable.minor)}）`)}
              </Button>
              <p className="basis-full text-xs text-slate-500">
                {t("Redeemed cards can't be resold.", "兑换后不能再转卖。")}
              </p>
            </>
          ) : null}
          <Button
            size="sm"
            variant="outline"
            className={cn(actionButton, "justify-self-start")}
            onPress={() => onInventory?.(id)}
          >
            {t("Open this order’s cards", "查看本单卡密")}
          </Button>
        </div>
      )}
      {recovery && recovery.operation !== "deliver" && (
        <section className="grid min-w-0 gap-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-900">
          <h3 className="font-semibold">{t("Already paid?", "已经转账了？")}</h3>
          <label id={hintId} className="grid min-w-0 gap-1.5">
            {t("Payment time and last digits of the transaction ID", "付款时间和流水尾号")}
            <input required maxLength={800} className={cn(field, "h-9")}
              value={note} onChange={(e) => setNote(e.target.value)} />
          </label>
          <Button size="sm" variant="primary" className={cn(actionButton, "justify-self-start")}
            aria-describedby={!note.trim() ? hintId : undefined}
            isDisabled={work.busy || !note.trim()} onPress={() => handle(recovery.operation)}>
            {recovery.operation === "paid"
              ? t("I paid, restore order", "我已转账，恢复订单")
              : t("Report late payment", "报告迟到付款")}
          </Button>
          {recovery.reason && <p>{voucherReopenReason(recovery.reason, t)}</p>}
          <p className="text-xs leading-5">
            {t("If you did not pay, do nothing. A false report will block purchases.", "没转账就不用操作。虚假付款会被停止购买。")}
          </p>
        </section>
      )}
      {openCase && (
        <div className="grid min-w-0 gap-2 rounded-lg border border-slate-300 bg-slate-50 p-3 text-sm text-slate-700">
          <label className="grid min-w-0 gap-1.5 font-medium">
            {t("Question for the parties", "向当事人提问")}
            <textarea className={cn(field, "font-normal")} rows={2} maxLength={800} value={question}
              onChange={e => setQuestion(e.target.value)} />
          </label>
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <select className={cn(field, "h-9 w-auto max-w-full")} aria-label={t("Ask", "提问对象")} value={target}
              onChange={e => setTarget(e.target.value as typeof target)}>
              <option value="both">{t("Both parties", "双方")}</option>
              <option value="buyer">{t("Buyer", "买家")}</option>
              <option value="seller">{t("Seller", "卖家")}</option>
            </select>
            <Button size="sm" variant="outline" className={actionButton}
              isDisabled={work.busy || !question.trim() || (order.dispute?.questionCount ?? 0) >= 10}
              onPress={() => void write({ action: "ask", orderId: id, version: order.version, target, question: question.trim() })}>
              {t("Send question", "发送提问")}
            </Button>
            <span className="text-xs tabular-nums text-slate-600">{t("Questions sent", "已提问")} {order.dispute?.questionCount ?? 0}/10</span>
          </div>
        </div>
      )}
      {showNote && (
        <OrderNote note={note} setNote={setNote} placeholder={admin || mayAppeal || reversal ? undefined : hint.field}
          label={mayAppeal ? t("Appeal reason (one submission only)", "申诉理由（只能提交一次）")
            : admin ? t("Reason for the decision", "处理理由") : t("Evidence or explanation", "凭据或说明")} />
      )}
      {!admin && seller && (reviewable || recovery?.operation === "deliver") && order.buyerRecord && (
        <BuyerRecord record={order.buyerRecord} t={t} />
      )}
      {((buyer && awaiting) ||
        (!admin && seller && (reviewable || reversal || recovery?.operation === "deliver")) ||
        openCase || (independent && order.restricted)) && (
        <label id={checkId} className="flex items-start gap-2 text-sm text-slate-700">
          <input
            type="checkbox"
            className="mt-0.5 size-4 shrink-0"
            checked={checked}
            onChange={(e) => setCheckedVersion(e.target.checked ? order.version : null)}
          />
          {admin
            ? t(
                "I have checked the payment evidence from both parties.",
                "我已核实双方的付款证据。",
              )
            : buyer
              ? t(
                  "I have checked this order’s payment status before submitting.",
                  "我已核对本订单的实际付款状态。",
                )
              : t(
                  "I verified the full payment in my receiving account.",
                  "我已在收款账户核实全额到账。",
                )}
        </label>
      )}
      {writeError ? (
        <p role="alert" className={cn(errorLine, "break-words")}>
          <MoneyError>{writeError}</MoneyError>
        </p>
      ) : null}
      {recovery?.operation === "deliver" && (
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-sm text-slate-700">
          <Button size="sm" variant="primary" className={actionButton}
            isDisabled={!confirmed || !!recovery.reason} onPress={() => handle("deliver")}>
            {t("Payment received, deliver", "已收到款，交卡")}
          </Button>
          {recovery.missing ? (
            <>
              <span className="text-amber-800">{t(
                `List ${recovery.missing} more ${faceLabel(order.faceMinor)} ${recovery.missing === 1 ? "voucher" : "vouchers"} in one listing to deliver.`,
                `再挂 ${recovery.missing} 张 ${faceLabel(order.faceMinor)} 的卡才能交付。请放在同一挂售里。`,
              )}</span>
              <a className="inline-flex h-9 items-center rounded text-sky-800 underline focus-visible:outline-offset-[-2px]" href="#voucher-stock">
                {t("List vouchers", "去挂售")}
              </a>
            </>
          ) : recovery.reason ? (
            <span className="text-amber-800">{voucherReopenReason(recovery.reason, t)}</span>
          ) : (
            <span>{t(
              `Uses ${order.quantity} listed ${faceLabel(order.faceMinor)} ${order.quantity === 1 ? "voucher" : "vouchers"}.`,
              `从在售的 ${faceLabel(order.faceMinor)} 卡里取 ${order.quantity} 张`,
            )}</span>
          )}
        </div>
      )}
      {openCase && wait.text && (
        <p id={waitId} className="text-sm leading-5 tabular-nums text-amber-800">{wait.text}</p>
      )}
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {mayAppeal && (
          <Button size="sm" variant="outline" className={actionButton} isDisabled={work.busy || !note.trim()}
            onPress={() => handle("appeal")}>
            {t("Appeal purchase restriction", "申诉购买限制")}
          </Button>
        )}
        {!admin && buyer && awaiting && (
          <>
            <Button
              size="sm"
              variant="primary"
              className={actionButton}
              isDisabled={!confirmed || clock > deadline + 120000}
              aria-describedby={!checked ? checkId : undefined}
              onPress={() => handle("paid")}
            >
              {t("I have paid", "我已付款")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              isDisabled={!confirmed}
              aria-describedby={!checked ? checkId : undefined}
              onPress={() => handle("cancel")}
            >
              {t("Unpaid · cancel", "未付款，取消订单")}
            </Button>
          </>
        )}
        {!admin && seller && reviewable && (
          <Button
            size="sm"
            variant="primary"
            className={actionButton}
            isDisabled={!confirmed}
            aria-describedby={!checked ? checkId : undefined}
            onPress={() => handle("deliver")}
          >
            {t("Payment received · deliver cards", "确认收款并交卡")}
          </Button>
        )}
        {!admin && order.state === "paid" && (
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              aria-describedby={!note.trim() ? hintId : undefined}
              isDisabled={work.busy || !note.trim()}
              onPress={() => handle("dispute")}
            >
              {t("Open dispute", "发起争议")}
            </Button>
            {!note.trim() && <span id={hintId} className="text-xs text-slate-600">{hint.button}</span>}
          </div>
        )}
        {!admin && (reviewable || late || reversal) && (
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            isDisabled={work.busy || !note.trim()}
            aria-describedby={!note.trim() && order.state === "paid" ? hintId : undefined}
            onPress={() => handle("note")}
          >
            {t("Add evidence", "补充证据")}
          </Button>
        )}
        {reversal && (independent || (!admin && seller)) && (
          <ReversalActions role={order.role} t={t} ready={confirmed && (!admin || !!note.trim())}
            waitId={wait.buyer ? waitId : undefined} settle={() => handle("reversalSettled")} resolve={resolve} />
        )}
        {withdrawal && (
          <Button size="sm" variant="outline" className={cn(actionButton, "max-w-full whitespace-normal")}
            isDisabled={work.busy} onPress={() => setWithdrawVersion(order.version)}>
            {withdrawal.trigger}
          </Button>
        )}
        {independent && order.state === "disputed" && (
          <>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              isDisabled={!confirmed || !note.trim() || !!wait.seller}
              aria-describedby={wait.seller ? waitId : undefined}
              onPress={() => resolve("deliver")}
            >
              {t("Award cards to buyer", "裁决交付买家")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              isDisabled={!confirmed || !note.trim() || !!wait.buyer}
              aria-describedby={wait.buyer ? waitId : undefined}
              onPress={() => resolve("return")}
            >
              {t("Return cards to seller", "裁决归还卖家")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              className={actionButton}
              isDisabled={!confirmed || !note.trim() || !!wait.buyer}
              aria-describedby={wait.buyer ? waitId : undefined}
              onPress={() => resolve("falsePayment")}
            >
              {t(
                "False payment · return cards",
                "核实虚假付款并归还卡密",
              )}
            </Button>
          </>
        )}
        {independent && late && (
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            isDisabled={!confirmed || !note.trim()}
            onPress={() => resolve("closeLate")}
          >
            {t("Record external resolution", "登记线下处理结果")}
          </Button>
        )}
        {independent && order.restricted && (
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            isDisabled={!confirmed || !note.trim()}
            onPress={() => resolve("clearRestriction")}
          >
            {t("Correct buyer restriction", "更正买家限制")}
          </Button>
        )}
        {independent && order.restricted && order.appealPending && (
          <Button size="sm" variant="outline" className={actionButton} isDisabled={!confirmed || !note.trim()}
            onPress={() => resolve("uphold")}>
            {t("Uphold decision", "维持原判")}
          </Button>
        )}
      </div>
      {withdrawal && withdrawVersion === order.version && (
        <Modal.Backdrop isOpen onOpenChange={open => { if (!open) setWithdrawVersion(null); }}>
          <Modal.Container placement="center" className="p-4">
            <Modal.Dialog className="light flex max-h-[calc(100dvh-2rem)] w-full min-w-0 max-w-md flex-col overflow-hidden rounded-xl bg-card text-card-foreground">
              <Modal.CloseTrigger />
              <Modal.Header className="pe-14">
                <Modal.Heading>{t("Withdraw your payment report?", "撤回付款声明？")}</Modal.Heading>
              </Modal.Header>
              <Modal.Body className="grid min-h-0 gap-2 overflow-y-auto text-sm text-slate-700">
                <p>{withdrawal.warning}</p>
                <p role="status" className={cn("font-medium", withdrawal.recorded ? "text-amber-800" : "text-slate-700")}>{withdrawal.record}</p>
              </Modal.Body>
              <Modal.Footer className="flex-wrap justify-end gap-2">
                <Button variant="ghost" className="min-h-11" onPress={() => setWithdrawVersion(null)}>
                  {t("Go back", "返回")}
                </Button>
                <Button variant="primary" className="min-h-11 max-w-full whitespace-normal" isDisabled={work.busy}
                  onPress={() => { setWithdrawVersion(null); handle("withdraw"); }}>
                  {withdrawal.confirm}
                </Button>
              </Modal.Footer>
            </Modal.Dialog>
          </Modal.Container>
        </Modal.Backdrop>
      )}
      <details onToggle={(e) => setShowHistory(e.currentTarget.open)}>
        <summary className="cursor-pointer rounded text-sm font-medium text-slate-700 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
          {t("Order history", "订单记录")}
        </summary>
        {showHistory && (
          <History id={id} revision={order.version} admin={admin} />
        )}
      </details>
      {mayReport && <ReversalReport t={t} note={note} setNote={setNote} busy={work.busy} submit={() => handle("reversed")} />}
      {writeError && note && !showNote && !mayReport && !recovery && (
        <p className="whitespace-pre-wrap text-sm text-slate-700 wrap-anywhere">{t("Unsent text", "未提交的说明")} · {note}</p>
      )}
    </article>
  );
}

function History({
  id,
  revision,
  admin,
}: {
  id: string;
  revision: number;
  admin: boolean;
}) {
  const t = useVText(),
    status = useStatus(),
    history = useVoucherList<OrderEvent>("events", revision, "", admin, id);
  const roles = {
    buyer: t("Buyer", "买家"),
    seller: t("Seller", "卖家"),
    handler: t("Handler", "处理人"),
    system: t("Router", "系统"),
  };
  return (
    <>
      <ol className="mt-2 divide-y divide-slate-200">
        {history.items.map((e) => (
          <li key={e.id} className="grid gap-1 py-2 text-sm text-slate-700">
            <span>
              {new Date(e.at).toLocaleString()} · {roles[e.role]} ·{" "}
              {status(e.action)}
            </span>
            {e.note && (
              <p className="whitespace-pre-wrap break-words">{e.note}</p>
            )}
          </li>
        ))}
      </ol>
      <PageEnd list={history} />
    </>
  );
}
