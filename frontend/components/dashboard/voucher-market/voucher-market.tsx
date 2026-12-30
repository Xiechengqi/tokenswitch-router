"use client";
/* Voucher market page: the main way Router balance changes hands.
 * Buyers pay a seller directly for prepaid balance cards; sellers turn spare
 * balance (and Provider earnings, which cannot be withdrawn) into cash.
 * Tabs match the Share and Client markets:
 *   - Shop (public): the listings. Its "Mine" filter shows the buyer's orders,
 *     their cards and the code redeem form (`?view=mine`);
 *   - Selling (`?view=selling`): sales orders and every card, one per tile:
 *     issue, list, reprice, withdraw, export or redeem;
 *   - Manage (`?view=manage`): the audit of voucher orders and cases, for the
 *     finance owner and dispute handlers.
 * `?order=` opens one order and `?cardOrder=` narrows the cards to one order.
 * Old links (`orders`, `cards`, `redeem`, `audit`) map onto these in voucherMarketView. */
import { MoneyError } from "@/components/wallet/money-error";
import { FinanceHoldNotice } from "@/components/market/market-wallet-balance-provider";
import { MarketHeader, marketPage } from "@/components/market/market-header";
import { SellerSteps } from "@/components/market/seller-steps";
import type { SegmentedControlItem } from "@/components/common/segmented-control";
import { publicPages } from "@/lib/public-pages";
import * as React from "react";
import { Button } from "@heroui/react";
import { Loader2 } from "lucide-react";
import { BuyersWaiting } from "@/components/market/alerts/demand";
import { useSearchParams } from "next/navigation";
import { useAuth } from "@/components/auth/auth-provider";
import { ROUTER_OPEN_LOGIN_EVENT } from "@/components/dashboard/client-market/host-utils";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { VoucherOperations as VoucherOperationsComponent } from "@/components/settings/voucher-finance";
import { voucherMarketView, type VoucherMarketView } from "@/lib/dashboard-nav";
import {
  voucherRead,
  type Order,
  type VoucherAccess,
  type VoucherPage,
} from "@/lib/market-vouchers";
import { replaceCurrentSearch } from "@/lib/url-search";
import { useMarketTabPreference } from "@/lib/use-market-tab-preference";
import { usePersistentState } from "@/lib/use-persistent-state";
import { lazyModule } from "@/components/common/lazy-module";
import { cn } from "@/lib/utils";
import {
  Feedback,
  VOUCHER_ACTIVE_POLL_MS,
  VOUCHER_POLL_MS,
  errorLine,
  heading,
  useVText,
  useVoucherActions,
  useVoucherErrorText,
  useVoucherPulse,
  type Actions,
} from "./voucher-controls";
import type { VoucherInventory as VoucherInventoryComponent } from "./voucher-inventory";
import type { VoucherMine as VoucherMineComponent } from "./voucher-mine";
import type { VoucherOrders as VoucherOrdersComponent } from "./voucher-orders";
import { voucherWaiting, type VoucherWaiting } from "./voucher-orders";
import { VoucherShop } from "./voucher-shop";

type OperationsProps = React.ComponentProps<typeof VoucherOperationsComponent>;
type InventoryProps = React.ComponentProps<typeof VoucherInventoryComponent>;
type MineProps = React.ComponentProps<typeof VoucherMineComponent>;
type OrdersProps = React.ComponentProps<typeof VoucherOrdersComponent>;
const [LazyVoucherOperations] = lazyModule<OperationsProps>(async () => (await import("@/components/settings/voucher-finance")).VoucherOperations, { regions: ["settings"] });
const [LazyVoucherInventory] = lazyModule<InventoryProps>(async () => (await import("./voucher-inventory")).VoucherInventory);
const [LazyVoucherMine] = lazyModule<MineProps>(async () => (await import("./voucher-mine")).VoucherMine);
const [LazyVoucherOrders] = lazyModule<OrdersProps>(async () => (await import("./voucher-orders")).VoucherOrders);
const [LazyVoucherSales] = lazyModule<{ revision: number }>(async () => (await import("./voucher-sales")).VoucherSales, { quiet: true });

type Linked = { view: VoucherMarketView; order: string; cardOrder: string };
type Choose = (
  view: VoucherMarketView,
  link?: { order?: string; cardOrder?: string },
) => void;
type Tab = "shop" | "selling" | "manage";
const tabOf = (view: VoucherMarketView): Tab => (view === "mine" ? "shop" : view);

function VoucherHeader({
  tab,
  items,
  show,
  guest = false,
  signIn = false,
}: {
  tab: Tab;
  /** Signed in: selling carries the payments to check. */
  items?: SegmentedControlItem<Tab>[];
  show: (tab: Tab) => void;
  guest?: boolean;
  signIn?: boolean;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  const page = publicPages["/vouchers/"];
  const intro = {
    shop: guest
      ? t(page.description, page.zhDescription)
      : t(
          "Pay the seller directly. Once they confirm, the cards redeem into your balance at once.",
          "直接付款给卖家，对方确认收款后交卡，兑换后余额立即到账。",
        ),
    selling: t(
      "Turn spare balance or Provider earnings into cards. Buyers pay you directly.",
      "把闲置余额或供应商收益做成卡密卖出，买家直接付款给你。",
    ),
    manage: t(
      "Review orders and disputes, and check the card inventory.",
      "复核订单和争议，核对卡密库存。",
    ),
  };
  return (
    <MarketHeader<Tab>
      title={t(page.name, page.zhName)}
      intro={intro[tab]}
      view={tab}
      items={items ?? [
        { id: "shop", label: translate("market.tab.catalog") },
        { id: "selling", label: translate("market.tab.selling") },
      ]}
      show={(next) => next !== tab && show(next)}
      signIn={signIn ? t("Sign in to buy or sell", "登录后购买或挂售") : undefined}
    />
  );
}

function linkedFrom(
  params: URLSearchParams,
  fallback: VoucherMarketView,
): Linked {
  return {
    view: voucherMarketView(params.get("view") ?? fallback),
    order: params.get("order") || "",
    cardOrder: params.get("cardOrder") || "",
  };
}

export function VoucherMarketPage() {
  const t = useVText();
  const { session, loading } = useAuth();
  const searchParams = useSearchParams();
  const query = searchParams.toString();
  const { remembered, remember, hydrated: tabHydrated } =
    useMarketTabPreference("voucher");
  // Under Shop, "All" or "Mine": remembered apart from the top-level tab, so
  // a reload or a trip to Selling comes back to the same one.
  const [shopMine, rememberShopMine, mineHydrated] = usePersistentState(
    "tokenswitch_router_voucher_shop_mine_v1",
    false,
  );
  const hydrated = tabHydrated && mineHydrated;
  const actor = session?.authenticated ? session.user?.id || "" : "";
  const [selection, setSelection] = React.useState<{ query: string; linked: Linked } | null>(null);
  const shopView: VoucherMarketView = actor && shopMine === true ? "mine" : "shop";
  // The browser still knows the audit by its own name; it is under Manage now.
  const fallback = !actor || query ? shopView
    : remembered === "audit" ? "manage" : remembered === "selling" ? "selling" : shopView;
  const linked = selection?.query === query ? selection.linked : linkedFrom(searchParams, fallback);
  const choose = React.useCallback<Choose>((view, link = {}) => {
    const next: Linked = {
      view,
      order: link.order || "",
      cardOrder: link.cardOrder || "",
    };
    setSelection({ query, linked: next });
    replaceCurrentSearch((params) => {
      if (view === "shop") params.delete("view");
      else params.set("view", view);
      if (next.order) params.set("order", next.order);
      else params.delete("order");
      if (next.cardOrder) params.set("cardOrder", next.cardOrder);
      else params.delete("cardOrder");
    });
  }, [query]);
  // Links to this page with another query (notifications, the navbar tab, the
  // wallet's redeem link) override the page's own query edits.
  React.useEffect(() => {
    setSelection((current) => current?.query === query ? current : null);
  }, [query]);
  const chooseTab = (tab: Tab) => {
    remember(tab === "shop" ? "catalog" : tab === "manage" ? "audit" : tab);
    choose(tab === "shop" ? shopView : tab);
  };
  // Only the switch itself is remembered; an order link opening Mine is a
  // visit, not a preference.
  const chooseShopMine = (mine: boolean) => {
    rememberShopMine(mine);
    remember("catalog");
    choose(mine ? "mine" : "shop");
  };

  return (
    <main className={marketPage}>
      {(actor && !hydrated) ? (
        <>
          <VoucherHeader tab={tabOf(linked.view)} show={() => {}} />
          <div className="flex min-h-48 items-center justify-center gap-2 text-sm text-slate-500">
            <Loader2
              className="size-4 animate-spin motion-reduce:animate-none"
              aria-hidden
            />
            {t("Loading…", "加载中…")}
          </div>
        </>
      ) : actor ? (
        <SignedInMarket
          key={actor}
          actor={actor}
          canManageFinance={session?.canManageFinance === true}
          isAdmin={session?.isAdmin === true}
          linked={linked}
          choose={choose}
          chooseTab={chooseTab}
          chooseShopMine={chooseShopMine}
        />
      ) : (
        <SignedOutMarket wanted={linked.view} checking={loading} chooseTab={chooseTab} />
      )}
    </main>
  );
}

function SignedOutMarket({
  wanted,
  checking,
  chooseTab,
}: {
  wanted: VoucherMarketView;
  /** The session is still being read, so nobody is offered to sign in yet. */
  checking: boolean;
  chooseTab: (tab: Tab) => void;
}) {
  const t = useVText();
  const work = useVoucherActions("");
  // Guests see stock and prices move too.
  useVoucherPulse(work);
  const signIn = () =>
    window.dispatchEvent(new CustomEvent(ROUTER_OPEN_LOGIN_EVENT));
  const selling = wanted === "selling";
  const header = (
    <VoucherHeader
      guest
      tab={selling ? "selling" : "shop"}
      show={chooseTab}
      signIn={!checking && wanted === "shop"}
    />
  );
  if (selling)
    return (
      <>
        {header}
        <SellerSteps current={0} steps={[
          {
            title: t("Buyers pay directly into your account", "买家直接付款到你的收款账户"),
            content: (
              <Button size="sm" variant="primary" className="h-9 justify-self-start" onPress={signIn}>
                {t("Sign in to start", "登录后开始")}
              </Button>
            ),
          },
          { title: t("Turn your balance into vouchers and set a price", "用平台余额制卡，自己定价") },
          { title: t("Verify payment before releasing the cards", "买家付款后，核实到账再确认交卡") },
        ]} />
      </>
    );
  return (
    <>
      {header}
      {/* Order and card links from emails land here before sign-in. */}
      {wanted !== "shop" ? (
        <div className="flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border border-slate-300 bg-slate-50 px-4 py-3 text-sm text-slate-700">
          <span>
            {t("Sign in to see your orders and cards.", "登录后即可查看你的订单和卡密。")}
          </span>
          <Button size="sm" variant="primary" className="h-9" onPress={signIn}>
            {t("Sign in", "登录")}
          </Button>
        </div>
      ) : null}
      <VoucherShop authed={false} work={work} onOrdered={() => {}} />
    </>
  );
}

type Role = "buyer" | "seller";
/**
 * Orders waiting on the caller, for the tab badges: unpaid orders they bought
 * and payments they have to check on orders they sold (overdue ones too;
 * disputes with an independent handler are not theirs). Counts the newest
 * page only.
 * `open`: some order of theirs is still moving (either side may act next).
 * A side whose order list is on screen (`shown`) reports through `report`
 * from that list's own reads; only the other side is read here.
 */
function useWaitingOrders(
  { revision, pulse }: Actions,
  shown: Record<Role, boolean>,
) {
  const [waiting, setWaiting] = React.useState<Record<Role, VoucherWaiting>>({
    buyer: { waiting: 0, overdue: 0, open: false },
    seller: { waiting: 0, overdue: 0, open: false },
  });
  const set = React.useCallback(
    (role: Role, value: VoucherWaiting) =>
      setWaiting((old) =>
        old[role].waiting === value.waiting &&
        old[role].overdue === value.overdue &&
        old[role].open === value.open
          ? old
          : { ...old, [role]: value },
      ),
    [],
  );
  /** Roles whose on-screen list shows its unsearched first page, kept fresh by the pulse. */
  const covered = React.useRef<Record<Role, boolean>>({
    buyer: false,
    seller: false,
  });
  const report = React.useCallback(
    (role: Role) => (value: VoucherWaiting | null) => {
      covered.current[role] = value !== null;
      if (value) set(role, value);
    },
    [set],
  );
  // An on-screen list reports for its role, unless it is searched or paged
  // (`null`); a hidden one rereads on writes alone.
  const reportBuyer = React.useMemo(() => report("buyer"), [report]);
  const reportSeller = React.useMemo(() => report("seller"), [report]);
  const visible = React.useRef(shown);
  visible.current = shown;
  React.useEffect(() => {
    let live = true;
    const roles = (["buyer", "seller"] as const).filter(
      (role) => !visible.current[role] || !covered.current[role],
    );
    void Promise.allSettled(
      roles.map((role) =>
        voucherRead<VoucherPage<Order>>("orders", { role }).then((page) => ({
          role,
          value: voucherWaiting(page.items, role),
        })),
      ),
    ).then((results) => {
      // A failed count keeps the last answer; it only drives a badge.
      if (!live) return;
      for (const result of results)
        if (result.status === "fulfilled")
          set(result.value.role, result.value.value);
    });
    return () => {
      live = false;
    };
  }, [revision, pulse, set]);
  return {
    buying: waiting.buyer.waiting,
    selling: waiting.seller.waiting,
    sellingOverdue: waiting.seller.overdue,
    open: waiting.buyer.open || waiting.seller.open,
    reportBuyer,
    reportSeller,
  };
}

/**
 * The management tab: always for the finance owner; for another administrator only
 * once the cases read shows they handle voucher disputes. null while unknown.
 */
function useCanAudit(owner: boolean, admin: boolean) {
  const [handler, setHandler] = React.useState<boolean | null>(null);
  React.useEffect(() => {
    if (owner || !admin) return;
    let live = true;
    voucherRead<VoucherPage<Order>>("cases", {}, true)
      .then(() => live && setHandler(true))
      .catch(() => live && setHandler(false));
    return () => {
      live = false;
    };
  }, [owner, admin]);
  return owner ? true : admin ? handler : false;
}

function SignedInMarket({
  actor,
  canManageFinance,
  isAdmin,
  linked,
  choose,
  chooseTab,
  chooseShopMine,
}: {
  actor: string;
  canManageFinance: boolean;
  isAdmin: boolean;
  linked: Linked;
  choose: Choose;
  chooseTab: (tab: Tab) => void;
  /** Shop's "All" / "Mine" switch, remembered in the browser. */
  chooseShopMine: (mine: boolean) => void;
}) {
  const t = useVText();
  const { t: translate } = useLocaleText();
  const work = useVoucherActions(actor);
  const errorText = useVoucherErrorText();
  const [access, setAccess] = React.useState<VoucherAccess | null>(null);
  const [accessError, setAccessError] = React.useState("");
  const [visitedSelling, setVisitedSelling] = React.useState(
    linked.view === "selling",
  );
  const canAudit = useCanAudit(canManageFinance, isAdmin);
  // A link to management stays put until access is known, then falls back.
  const view: VoucherMarketView =
    linked.view === "manage" && canAudit === false ? "shop" : linked.view;
  const tab = tabOf(view);
  const waiting = useWaitingOrders(work, {
    buyer: view === "mine",
    seller: view === "selling",
  });
  // Faster while an order waits on a payment or a delivery, so the other
  // side's step shows up without a manual refresh.
  useVoucherPulse(
    work,
    waiting.open ? VOUCHER_ACTIVE_POLL_MS : VOUCHER_POLL_MS,
  );

  React.useEffect(() => {
    if (view === "selling") setVisitedSelling(true);
  }, [view]);
  React.useEffect(() => {
    if (view !== linked.view) choose(view);
  }, [view, linked.view, choose]);
  // The policy (wallet pause, pricing) only matters under Selling: a pulse
  // rereads it there; a write rereads it wherever the page is.
  const [policyNonce, setPolicyNonce] = React.useState(0);
  const policyPulse = view === "selling" ? work.pulse : 0;
  React.useEffect(() => {
    if (policyPulse) setPolicyNonce((n) => n + 1);
  }, [policyPulse]);
  React.useEffect(() => {
    let live = true;
    voucherRead<VoucherAccess>("policy")
      .then((value) => {
        if (!live) return;
        setAccess(value);
        setAccessError("");
      })
      .catch((e) => {
        if (live) setAccessError(errorText(e));
      });
    return () => {
      live = false;
    };
    // A pulse picks up a wallet pause or resume while Selling is open.
  }, [work.revision, policyNonce, errorText]);

  // Tabs stay mounted while hidden (a selection, a filter or loaded pages
  // survive a tab switch); a pulse of 0 stops a hidden view's polling, and
  // the next real pulse refreshes it on return.
  const hush = (on: boolean) => (on ? work : { ...work, pulse: 0 });
  const shopWork = hush(tab === "shop");
  const mineWork = hush(view === "mine");
  const sellingWork = hush(view === "selling");

  const sellingLabel = translate("market.tab.selling");
  const items: SegmentedControlItem<Tab>[] = [
    { id: "shop", label: translate("market.tab.catalog") },
    {
      id: "selling",
      label: (
        <>
          {sellingLabel}
          {waiting.selling ? (
            <span
              className={cn(
                "ml-1.5 tabular-nums",
                waiting.sellingOverdue ? "text-rose-600" : "text-amber-600",
              )}
            >
              {waiting.selling}
            </span>
          ) : null}
        </>
      ),
      ariaLabel: waiting.selling
        ? waiting.sellingOverdue
          ? t(
              `${sellingLabel}, ${waiting.selling} payments to check, ${waiting.sellingOverdue} overdue`,
              `${sellingLabel}，${waiting.selling} 笔待确认收款，其中 ${waiting.sellingOverdue} 笔已逾期`,
            )
          : t(
              `${sellingLabel}, ${waiting.selling} payments to check`,
              `${sellingLabel}，${waiting.selling} 笔待确认收款`,
            )
        : undefined,
    },
    ...(canAudit
      ? [{ id: "manage" as const, label: translate("market.tab.manage") }]
      : []),
  ];

  return (
    <>
      <VoucherHeader
        tab={tab}
        items={items}
        show={(next) => {
          work.setError("");
          chooseTab(next);
        }}
      />

      <FinanceHoldNotice />
      {/* Open dialogs show their own errors (useClaimedError); the audit has its own feedback. */}
      {view === "manage" ? null : <Feedback work={work} />}

      <div hidden={tab !== "shop"} className="grid min-w-0">
        <VoucherShop
          authed
          work={shopWork}
          onOrdered={(id) => choose("mine", { order: id })}
          onSell={() => chooseTab("selling")}
          buyerAllowance={access?.buyer}
          mine={{
            selected: view === "mine",
            count: waiting.buying,
            onChange: chooseShopMine,
            view: (
              <LazyVoucherMine
                work={mineWork}
                order={view === "mine" ? linked.order : ""}
                cardOrder={view === "mine" ? linked.cardOrder : ""}
                onOrder={(id) =>
                  choose("mine", { order: id, cardOrder: linked.cardOrder })
                }
                onCards={(orderId) =>
                  choose("mine", { order: linked.order, cardOrder: orderId })
                }
                onSellerOrder={(id) => choose("selling", { order: id })}
                onWaiting={view === "mine" ? waiting.reportBuyer : undefined}
              />
            ),
          }}
        />
      </div>
      {/* Kept mounted once opened so a card selection survives a tab switch. */}
      {visitedSelling ? (
        <div hidden={view !== "selling"} className="grid min-w-0 gap-5">
          <BuyersWaiting market="voucher" version={work.revision} />
          <LazyVoucherOrders
            work={sellingWork}
            role="seller"
            hideEmpty
            initialId={view === "selling" ? linked.order : ""}
            onSelect={(id) =>
              choose("selling", { order: id, cardOrder: linked.cardOrder })
            }
            onOtherRole={(role, id) => {
              if (role === "buyer") choose("mine", { order: id });
            }}
            onWaiting={view === "selling" ? waiting.reportSeller : undefined}
          >
            {(hasOrders) => access ? (
              <LazyVoucherInventory
                access={access}
                hasOrders={hasOrders}
                work={sellingWork}
                orderFilter={view === "selling" ? linked.cardOrder : ""}
                onClearFilter={() => choose("selling", { order: linked.order })}
              />
            ) : accessError ? (
              <p role="alert" className={errorLine}>
                <MoneyError>{accessError}</MoneyError>
              </p>
            ) : (
              <p
                role="status"
                className="py-6 text-center text-sm text-slate-500"
              >
                {t("Loading…", "加载中…")}
              </p>
            )}
          </LazyVoucherOrders>
          <LazyVoucherSales revision={work.revision} />
        </div>
      ) : null}
      {view === "manage" && canAudit ? (
        <section aria-labelledby="voucher-audit" className="grid min-w-0 gap-3">
          <h2 id="voucher-audit" className={heading}>{translate("market.tab.audit")}</h2>
          <LazyVoucherOperations
            actor={actor}
            owner={canManageFinance}
            initialId={linked.order}
            onSelect={(id) => choose("manage", { order: id })}
            refreshKey={work.revision}
          />
        </section>
      ) : null}
    </>
  );
}
