"use client";
import { MoneyError, useMoneyErrorText } from "@/components/wallet/money-error";
import * as React from "react";
import { Check, Copy, Loader2, Minus, Plus } from "lucide-react";
import { Button, toast } from "@heroui/react";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ApiError } from "@/lib/api";
import {
  faceLabel,
  money,
  voucherPrice,
  voucherRead,
  voucherWrite,
  type VoucherPage,
  type VoucherCommand,
  type Receipt,
} from "@/lib/market-vouchers";

import { cn } from "@/lib/utils";

/* Dashboard rules (CLAUDE.md "Dashboard Toolbars" and "Contrast traps"):
 * 36px controls, slate-300 field edges, focus drawn inside the element so
 * scrolling lists and dialogs cannot clip it, and white buttons only. */
export const field =
  "min-h-9 w-full min-w-0 rounded-md border border-input bg-white px-2.5 py-1.5 text-sm text-foreground shadow-sm hover:border-slate-400 placeholder:text-muted-foreground/50 disabled:cursor-not-allowed disabled:opacity-60";
export const panel =
  "grid min-w-0 content-start gap-4 rounded-xl border border-slate-200 bg-white p-4 shadow-sm sm:p-5";
/** Classes for a HeroUI `<Button size="sm">`: 36px, with its focus outline
 * drawn inside so a scrolling list, table row or dialog cannot clip it. */
export const actionButton = "h-9 shrink-0 outline-offset-[-2px]! outline-ring!";
/** Filter tab or toggle: gray, sky when selected. */
export function chip(on: boolean) {
  return cn(
    "inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-xs transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50",
    on
      ? "bg-sky-100 font-semibold text-sky-800"
      : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900",
  );
}
export const heading =
  "shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500";
export const emptyState =
  "rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500";
export const errorLine =
  "min-w-0 break-words border-l-2 border-rose-400 bg-rose-50 px-3 py-2 text-sm text-rose-700";
/** A count beside a section heading; hidden at 0. */
export function Count({
  value,
  className,
}: {
  value: number;
  className?: string;
}) {
  return value ? (
    <span className={cn("ml-1.5 tabular-nums text-slate-400", className)}>
      {value}
    </span>
  ) : null;
}
export function useVText() {
  const { locale } = useLocaleText();
  return React.useCallback(
    (en: string, zh: string) => (locale === "zh-CN" ? zh : en),
    [locale],
  );
}
const orderDone: Record<string, [string, string]> = {
  paid: ["Payment declared", "已声明付款"],
  cancel: ["Order cancelled", "订单已取消"],
  withdraw: ["Payment report withdrawn", "已撤回付款声明"],
  deliver: ["Cards delivered", "卡密已交付"],
  dispute: ["Dispute opened", "已发起争议"],
  reversed: ["Payment reversal reported", "已报告付款撤回"],
  reversalSettled: ["Payment received. Case closed", "款已补回，已结案"],
  appeal: ["Appeal submitted", "已提交申诉"],
  note: ["Evidence added", "已补充说明"],
  late: ["Late payment reported", "已报告迟到付款"],
};
/** What a successful command tells the user; "" for commands whose result shows on screen. */
function successText(
  command: VoucherCommand,
  receipt: Receipt,
  t: (en: string, zh: string) => string,
) {
  if (receipt.creditedMinor !== undefined)
    return t(
      `Redeemed ${money(receipt.creditedMinor)} to your wallet`,
      `已将 ${money(receipt.creditedMinor)} 兑入平台余额`,
    );
  switch (command.action) {
    case "ask":
      return t("Question sent", "已发送提问");
    case "issue":
      return command.listMultiplierBps
        ? t(
            `Issued and listed ${faceLabel(command.faceMinor)} × ${command.quantity}`,
            `已制卡并挂售 ${faceLabel(command.faceMinor)} × ${command.quantity} 张`,
          )
        : t(
            `Issued ${faceLabel(command.faceMinor)} × ${command.quantity}`,
            `已制卡 ${faceLabel(command.faceMinor)} × ${command.quantity} 张`,
          );
    case "revealCodes":
      return command.handOff
        ? t(
            `Marked ${command.cardIds.length} card(s) as handed off`,
            `已将 ${command.cardIds.length} 张标记为已对外交付`,
          )
        : "";
    case "reclaimCards":
      return t(
        `Took ${command.cardIds.length} card(s) back into your stock`,
        `已收回 ${command.cardIds.length} 张到未使用`,
      );
    case "buy":
      return "";
    case "savePayment":
      return t("Payment setup saved", "收款设置已保存");
    case "listCards":
      return t(
        `Listed ${command.cardIds.length} card(s) at ${voucherPrice(command.multiplierBps, t)}`,
        `已按 ${voucherPrice(command.multiplierBps, t)} 挂售 ${command.cardIds.length} 张`,
      );
    case "repriceCards":
      return t(
        `Repriced ${command.cardIds.length} card(s) at ${voucherPrice(command.multiplierBps, t)}`,
        `已将 ${command.cardIds.length} 张改为 ${voucherPrice(command.multiplierBps, t)}`,
      );
    case "unlistCards":
      return t(
        `Took ${command.cardIds.length} card(s) back to unused`,
        `已撤回 ${command.cardIds.length} 张到未使用`,
      );
    case "order":
      if (command.operation === "paid" && command.note && receipt.id === command.orderId)
        return t("Sent to the seller for review", "已交给卖家核对");
      if (command.operation === "paid" && receipt.id !== command.orderId)
        return t("Order restored", "订单已恢复");
      return t(...orderDone[command.operation]);
    default:
      return t("Saved", "已保存");
  }
}
export { useMoneyErrorText as useVoucherErrorText };

export function useVoucherActions(actor: string, admin = false) {
  const lock = React.useRef(false);
  const alive = React.useRef(true);
  const [busy, setBusy] = React.useState(false);
  const [error, setErrorText] = React.useState("");
  const [refusedOrder, setRefusedOrder] = React.useState<string>();
  /** Where the error belongs: "" on the page, or a `scope` passed to `run`
   * (an order shows its own failure beside it). */
  const [errorScope, setErrorScope] = React.useState("");
  const setError = React.useCallback((message: string) => {
    setRefusedOrder(undefined);
    setErrorText(message);
    setErrorScope("");
  }, []);
  const [revision, setRevision] = React.useState(0);
  /** Open dialogs showing `error` themselves; the page line stays quiet. */
  const [claims, setClaims] = React.useState(0);
  /** Background refreshes (useVoucherPulse); unlike `revision`, never shows loading. */
  const [pulse, setPulse] = React.useState(0);
  const t = useVText();
  const errorText = useMoneyErrorText();
  React.useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  /** Resolves to the receipt, or undefined when the command failed (the error shows inline).
   * `options.success` replaces the toast text; "" sends none. `options.quiet`
   * skips the reload a write normally triggers (a single card flip changes
   * nothing else on screen, and a reload would drop pages loaded with "more").
   * `options.scope` files a failure under that scope instead of the page. */
  const run = async (
    command: VoucherCommand,
    done?: (receipt: Receipt) => void,
    options?: { success?: string; quiet?: boolean; scope?: string },
  ): Promise<Receipt | undefined> => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setError("");
    try {
      const receipt = await voucherWrite(actor, command, admin);
      // Issuing, buying and redeeming move the wallet; refresh the navbar balance.
      if (actor && !options?.quiet) notifyMarketBalanceChanged(actor);
      if (alive.current) {
        done?.(receipt);
        if (!options?.quiet) setRevision((r) => r + 1);
        const text = options?.success ?? successText(command, receipt, t);
        if (text) toast.success(text);
      }
      return receipt;
    } catch (e) {
      if (alive.current) {
        setErrorText(errorText(e));
        setErrorScope(options?.scope ?? "");
        if (e instanceof ApiError && e.code === "VOUCHER_BUYER_RESTRICTED"
          && e.details?.reason === "falsePayment" && typeof e.details.orderId === "string")
          setRefusedOrder(e.details.orderId);
      }
    } finally {
      lock.current = false;
      if (alive.current) setBusy(false);
    }
  };
  /** Takes over showing the error until the returned cleanup, which clears it. */
  const claim = React.useCallback(() => {
    setClaims((c) => c + 1);
    return () => {
      setClaims((c) => c - 1);
      setError("");
    };
  }, []);
  const beat = React.useCallback(() => setPulse((p) => p + 1), []);
  /** One write outside the lock, for work that runs beside others (a card
   * flip): no busy state, no page error, no reload. Throws on failure. */
  const send = React.useCallback(
    (command: VoucherCommand) => voucherWrite(actor, command, admin),
    [actor, admin],
  );
  return {
    actor,
    busy,
    error,
    errorScope,
    refusedOrder,
    revision,
    pulse,
    beat,
    claimed: claims > 0,
    claim,
    run,
    send,
    refresh: () => setRevision((r) => r + 1),
    setError,
  };
}
export type Actions = ReturnType<typeof useVoucherActions>;
export type OrderWrite = Extract<VoucherCommand, { action: "order" | "ask" | "resolve" }>;

/** A refusal may mean the version changed. Refresh without clearing the draft. */
export async function runOrderWrite(run: Actions["run"], command: OrderWrite, setDraft: (value: string) => void,
  done: (result: Receipt) => void, retry: () => void) {
  const receipt = await run(command, (result) => {
    setDraft("");
    done(result);
  }, { scope: `order:${command.orderId}` });
  if (!receipt) retry();
}

/** How often an open voucher page rereads what other people may change. */
export const VOUCHER_POLL_MS = 15_000;
/** While an order waits on the other side (payment or delivery). */
export const VOUCHER_ACTIVE_POLL_MS = 8_000;
/**
 * Beats `work.pulse` every `ms` while the page is visible, and once on
 * returning to it, so lists pick up other people's orders and listings.
 * It holds while a write runs or a dialog is open: the dialog works on the
 * figures it opened with, and a version check refuses stale ones.
 */
export function useVoucherPulse(
  work: Pick<Actions, "beat" | "busy" | "claimed">,
  ms = VOUCHER_POLL_MS,
) {
  const { beat } = work;
  const held = React.useRef(false);
  held.current = work.busy || work.claimed;
  React.useEffect(() => {
    const tick = () => {
      if (document.visibilityState === "visible" && !held.current) beat();
    };
    const timer = window.setInterval(tick, ms);
    document.addEventListener("visibilitychange", tick);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", tick);
    };
  }, [beat, ms]);
}
/**
 * When a list reloads: `revision` after a write (shows loading, so actions
 * wait for fresh figures) and `pulse` in the background (silent). A pulse of
 * 0 means the view is hidden and should not poll.
 */
export type VoucherClock = number | { revision: number; pulse: number };
function clockOf(clock: VoucherClock) {
  return typeof clock === "number" ? { revision: clock, pulse: 0 } : clock;
}
/** A dialog that shows `work.error` itself calls this so it is not repeated on the page. */
export function useClaimedError(work: Pick<Actions, "claim">) {
  const { claim } = work;
  React.useEffect(claim, [claim]);
}
/** The last page-level failure, inline; successes are toasts. Quiet while a
 * dialog shows it, or when it belongs to a scope (an order) shown there. */
export function Feedback({ work }: { work: Actions }) {
  return work.error && !work.claimed && !work.errorScope ? (
    <p role="alert" className={cn(errorLine, "break-words")}>
      <MoneyError>{work.error}</MoneyError>
    </p>
  ) : null;
}
/** A whole-number field with − / + buttons, clamped to 1…max. */
export function QuantityStepper({
  value,
  max,
  total = max,
  onChange,
  label,
  disabled: off,
}: {
  value: number;
  max: number;
  /** All there are, when more than one batch (`max`) can take. */
  total?: number;
  onChange: (value: number) => void;
  label: string;
  disabled?: boolean;
}) {
  const t = useVText();
  const top = Math.max(1, max);
  const disabled = off || max < 1;
  const set = (n: number) =>
    onChange(Math.min(top, Math.max(1, Math.floor(n) || 1)));
  // The field may be empty or out of range while typing; it settles on blur.
  const [draft, setDraft] = React.useState(String(value));
  React.useEffect(() => setDraft(String(value)), [value]);
  const button =
    "inline-flex h-9 w-9 shrink-0 items-center justify-center text-slate-600 transition-colors hover:bg-slate-50 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-40";
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="inline-flex h-9 items-stretch overflow-hidden rounded-md border border-input bg-white shadow-sm">
        <button
          type="button"
          className={cn(button, "border-r border-slate-200")}
          aria-label={t("One fewer", "减一张")}
          disabled={disabled || value <= 1}
          onClick={() => set(value - 1)}
        >
          <Minus className="h-3.5 w-3.5" />
        </button>
        <input
          type="number"
          inputMode="numeric"
          min={1}
          max={top}
          step={1}
          aria-label={label}
          disabled={disabled}
          className="w-16 min-w-0 bg-transparent text-center text-sm tabular-nums text-foreground outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-primary [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            const n = Number(e.target.value);
            if (e.target.value && Number.isInteger(n) && n >= 1) {
              onChange(Math.min(top, n));
              // Typing past the limit shows the limit, even when the value
              // was already there and the prop does not change.
              if (n > top) setDraft(String(top));
            }
          }}
          onBlur={() => {
            const n = Math.min(
              top,
              Math.max(1, Math.floor(Number(draft)) || 1),
            );
            onChange(n);
            setDraft(String(n));
          }}
        />
        <button
          type="button"
          className={cn(button, "border-l border-slate-200")}
          aria-label={t("One more", "加一张")}
          disabled={disabled || value >= top}
          onClick={() => set(value + 1)}
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      </div>
      <button
        type="button"
        className={chip(value === top)}
        disabled={disabled}
        onClick={() => set(top)}
      >
        {total > top
          ? t(`Max ${top}`, `最多 ${top}`)
          : t(`All ${top}`, `全部 ${top}`)}
      </button>
    </div>
  );
}
export function useVoucherList<T>(
  view: string,
  clock: VoucherClock,
  search = "",
  admin = false,
  id = "",
  /** `orders` only: keep the caller's buying or selling side. */
  role: "" | "buyer" | "seller" = "",
  /** More filters (`cards`: `face`, `state`); empty values are left out. */
  extra: Record<string, string> = {},
) {
  const [items, setItems] = React.useState<T[]>([]),
    [next, setNext] = React.useState<string | null>(null);
  /** The first page as read, for what a view adds beside `items` (`summary`). */
  const [first, setFirst] = React.useState<Record<string, unknown> | null>(
    null,
  );
  // A new object each render must not reload the list; its contents do.
  const filters = JSON.stringify(
    Object.fromEntries(Object.entries(extra).filter(([, v]) => v)),
  );
  const [error, setError] = React.useState(""),
    [loading, setLoading] = React.useState(true);
  /** The page that failed, so Retry continues there; "" is the first page. */
  const [failed, setFailed] = React.useState("");
  /** A "Load more" in flight (the button stays, busy); "" loads the first page. */
  const [loadingMore, setLoadingMore] = React.useState(false);
  const { revision, pulse } = clockOf(clock);
  const errorText = useMoneyErrorText();
  const generation = React.useRef(0);
  /** The filters last loaded; a write alone refetches without blanking the list. */
  const loaded = React.useRef<unknown>(null);
  const inFlight = React.useRef(false);
  /** Pages on screen; past the first, a background reload would cut the list short. */
  const pages = React.useRef(0);
  const load = React.useCallback(
    /** `silent`: a background reload that keeps the screen as it is on failure. */
    async (before = "", silent = false) => {
      if (silent && (inFlight.current || pages.current > 1)) return;
      const request = ++generation.current;
      inFlight.current = true;
      if (!silent) {
        setLoading(true);
        setLoadingMore(!!before);
        setError("");
      }
      try {
        const p = await voucherRead<VoucherPage<T>>(
          view,
          {
            before,
            search,
            id,
            ...(role ? { role } : {}),
            ...(JSON.parse(filters) as Record<string, string>),
          },
          admin,
        );
        if (request === generation.current) {
          setItems((old) => (before ? [...old, ...p.items] : p.items));
          if (!before) setFirst(p as unknown as Record<string, unknown>);
          setNext(p.next);
          pages.current = before ? pages.current + 1 : 1;
          if (silent) setError("");
        }
      } catch (e) {
        if (request === generation.current && !silent) {
          setError(errorText(e));
          setFailed(before);
        }
      } finally {
        if (request === generation.current) {
          inFlight.current = false;
          if (!silent) {
            setLoading(false);
            setLoadingMore(false);
          }
        }
      }
    },
    [view, admin, search, id, role, filters, errorText],
  );
  React.useEffect(() => {
    if (loaded.current !== load) {
      loaded.current = load;
      pages.current = 0;
      setItems([]);
      setNext(null);
      setFirst(null);
    }
    void load();
    return () => {
      generation.current++;
      inFlight.current = false;
    };
  }, [load, revision]);
  const latest = React.useRef(load);
  latest.current = load;
  React.useEffect(() => {
    if (pulse) void latest.current("", true);
  }, [pulse]);
  return {
    items,
    next,
    error,
    loading,
    loadingMore,
    load,
    /** Reloads the page that failed: "more" continues, the first page starts over. */
    retry: () => void load(failed),
    first,
  };
}
export function PageEnd<T>({
  list,
}: {
  list: ReturnType<typeof useVoucherList<T>>;
}) {
  const t = useVText();
  if (list.error)
    return (
      <div
        role="alert"
        className={cn(
          errorLine,
          "flex flex-wrap items-center justify-between gap-2",
        )}
      >
        <MoneyError>{list.error}</MoneyError>
        <Button
          size="sm"
          variant="outline"
          className={actionButton}
          onPress={list.retry}
        >
          {t("Retry", "重试")}
        </Button>
      </div>
    );
  // "Load more" stays in place while its page loads, so focus is not lost.
  if (list.next && (!list.loading || list.loadingMore))
    return <LoadMore list={list} />;
  if (list.loading)
    return (
      <p role="status" className="text-sm text-muted-foreground">
        {t("Loading…", "加载中…")}
      </p>
    );
  return null;
}
/** The next page; busy (not removed) while it loads. */
export function LoadMore({
  list,
  className,
}: {
  list: Pick<
    ReturnType<typeof useVoucherList<unknown>>,
    "next" | "loadingMore" | "load"
  >;
  className?: string;
}) {
  const t = useVText();
  return (
    <Button
      size="sm"
      variant="outline"
      className={cn(actionButton, "justify-self-center", className)}
      isDisabled={list.loadingMore}
      aria-busy={list.loadingMore}
      onPress={() => {
        if (list.next) void list.load(list.next);
      }}
    >
      {list.loadingMore ? t("Loading…", "加载中…") : t("Load more", "加载更多")}
    </Button>
  );
}
/**
 * Infinite scroll for a list inside its own scroll box (`root`): returns the
 * ref for a sentinel after the last item. When the sentinel nears the bottom
 * of the box, the next page loads; once it lands, a sentinel still in view
 * loads the one after. A failed page stops here until `retry`.
 */
export function useAutoLoad(
  list: Pick<
    ReturnType<typeof useVoucherList<unknown>>,
    "next" | "loading" | "error" | "load"
  >,
  root: React.RefObject<HTMLElement | null>,
) {
  const sentinel = React.useRef<HTMLDivElement>(null);
  const { next, loading, error, load } = list;
  React.useEffect(() => {
    const node = sentinel.current;
    if (!node || !next || loading || error) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) void load(next);
      },
      { root: root.current, rootMargin: "0px 0px 320px 0px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [next, loading, error, load, root]);
  return sentinel;
}
/**
 * The foot of an infinitely scrolling list: "Loading…" while a page reads,
 * the error with Retry when one failed, and "All N shown" at the end of a
 * list long enough to have scrolled.
 */
export function ScrollEnd<T>({
  list,
  sentinel,
  noun,
}: {
  list: ReturnType<typeof useVoucherList<T>>;
  sentinel: React.Ref<HTMLDivElement>;
  /** "All 120 cards shown": the count and noun at the end, or nothing. */
  noun?: (count: number) => string;
}) {
  const t = useVText();
  return (
    <>
      <div ref={sentinel} aria-hidden className="h-px" />
      {list.error ? (
        <div
          role="alert"
          className={cn(
            errorLine,
            "flex flex-wrap items-center justify-between gap-2",
          )}
        >
          <MoneyError>{list.error}</MoneyError>
          <Button
            size="sm"
            variant="outline"
            className={actionButton}
            onPress={list.retry}
          >
            {t("Retry", "重试")}
          </Button>
        </div>
      ) : list.loadingMore ? (
        <p
          role="status"
          className="flex items-center justify-center gap-2 py-3 text-xs text-slate-500"
        >
          <Loader2
            className="size-3.5 animate-spin motion-reduce:animate-none"
            aria-hidden
          />
          {t("Loading more…", "正在加载更多…")}
        </p>
      ) : !list.next && !list.loading && noun && list.items.length > 12 ? (
        <p className="py-3 text-center text-xs text-slate-400">
          {noun(list.items.length)}
        </p>
      ) : null}
    </>
  );
}
const statuses: Record<string, [string, string]> = {
  held: ["Unused", "未使用"],
  listed: ["On sale", "挂售中"],
  locked: ["Reserved", "订单锁定"],
  draft: ["Awaiting export activation", "待启用导出"],
  exported: ["Exported", "已导出"],
  redeemed: ["Redeemed", "已兑换"],
  awaiting_payment: ["Awaiting payment", "待付款"],
  paid: ["Payment declared", "买家已声明付款"],
  disputed: ["In dispute", "争议中"],
  delivered: ["Cards delivered", "卡密已交付"],
  cancelled: ["Cancelled", "已取消"],
  withdrawn: ["Payment report withdrawn", "已撤回付款声明"],
  expired: ["Expired", "已超时"],
  reopened: ["Restored", "已恢复"],
  returned: ["Returned to seller", "已归还卖家"],
  active: ["Active", "已启用"],
  void: ["Voided", "草稿已作废"],
  ordered: ["Order placed", "已下单"],
  note: ["Evidence added", "已补充说明"],
  late: ["Late payment reported", "已报告迟到付款"],
  lateClosed: ["Late payment case closed", "迟付案件已结案"],
  reversed: ["Payment reversal reported", "卖家报告付款撤回"],
  reversalSettled: ["Payment received. Case closed", "款已补回，已结案"],
  reversalConfirmed: ["Payment reversal confirmed", "已确认付款撤回"],
  reversalDismissed: ["Payment reversal dismissed", "未认定付款撤回，已结案"],
  clearRestriction: ["Restriction cleared", "已解除限制"],
  askedBuyer: ["Question for the buyer", "向买家提问"],
  askedSeller: ["Question for the seller", "向卖家提问"],
  askedBoth: ["Question for both parties", "向双方提问"],
  appealed: ["Buyer appeal", "买家申诉"],
  upheld: ["Decision upheld", "维持原判"],
  falsePayment: ["False payment confirmed", "已核实虚假付款"],
  escalated: ["Overdue payment escalated", "逾期付款已转入争议"],
};
export function useStatus() {
  const t = useVText();
  const { t: translate } = useLocaleText();
  return (value: string) => value === "depositOnDelivery" ? translate("walletVoucher.deposit.event")
    : statuses[value] ? t(...statuses[value]) : value;
}

/** One signed read (not a list), refetched after every write and, silently, on each pulse. */
export function useVoucherView<T>(view: string, clock: VoucherClock) {
  const { revision, pulse } = clockOf(clock);
  const errorText = useMoneyErrorText();
  const [data, setData] = React.useState<T | null>(null);
  const [error, setError] = React.useState("");
  const [loading, setLoading] = React.useState(true);
  const [nonce, setNonce] = React.useState(0);
  const generation = React.useRef(0);
  const inFlight = React.useRef(false);
  const read = React.useCallback(
    (silent: boolean) => {
      if (silent && inFlight.current) return;
      const request = ++generation.current;
      const current = () => request === generation.current;
      inFlight.current = true;
      if (!silent) {
        setError("");
        setLoading(true);
      }
      voucherRead<T>(view)
        .then((value) => {
          if (!current()) return;
          setData(value);
          if (silent) setError("");
        })
        .catch((e) => {
          if (current() && !silent)
            setError(errorText(e));
        })
        .finally(() => {
          if (!current()) return;
          inFlight.current = false;
          if (!silent) setLoading(false);
        });
    },
    [view, errorText],
  );
  React.useEffect(() => {
    read(false);
    return () => {
      generation.current++;
      inFlight.current = false;
    };
  }, [read, revision, nonce]);
  const latest = React.useRef(read);
  latest.current = read;
  React.useEffect(() => {
    if (pulse) latest.current(true);
  }, [pulse]);
  return { data, error, loading, retry: () => setNonce((n) => n + 1) };
}

/** Copies `text`; says so for two seconds. */
export function CopyButton({
  text,
  label,
  className,
}: {
  text: string;
  label: string;
  className?: string;
}) {
  const t = useVText();
  const [copied, setCopied] = React.useState(false);
  React.useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copied]);
  return (
    <Button
      size="sm"
      variant="outline"
      className={cn(actionButton, className)}
      onPress={() =>
        void navigator.clipboard.writeText(text).then(
          () => setCopied(true),
          () => setCopied(false),
        )
      }
    >
      {copied ? (
        <Check className="h-4 w-4 text-emerald-700" aria-hidden />
      ) : (
        <Copy className="h-4 w-4" aria-hidden />
      )}
      {copied ? t("Copied", "已复制") : label}
    </Button>
  );
}

/** The last 8 characters of a long id; a click copies all of it. */
export function ShortId({
  id,
  label,
}: {
  id: string;
  label: [string, string];
}) {
  const t = useVText();
  const [copied, setCopied] = React.useState(false);
  React.useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copied]);
  const name = copied
    ? t("Copied", "已复制")
    : t(`Copy ${label[0]} ${id}`, `复制${label[1]} ${id}`);
  return (
    <button
      type="button"
      title={id}
      aria-label={name}
      className="inline-flex h-9 items-center gap-1 rounded-md px-1.5 font-mono text-xs text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      onClick={() =>
        void navigator.clipboard.writeText(id).then(
          () => setCopied(true),
          () => setCopied(false),
        )
      }
    >
      {id.slice(-8)}
      {copied ? (
        <Check className="h-3 w-3 text-emerald-700" aria-hidden />
      ) : (
        <Copy className="h-3 w-3" aria-hidden />
      )}
    </button>
  );
}
