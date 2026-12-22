"use client";

import * as React from "react";
import { useAuth } from "@/components/auth/auth-provider";
import { notifyMarketBalanceChanged } from "@/lib/market-balance-events";
import { readAuthState } from "@/lib/auth";
import { sameLoginContext } from "@/lib/password-auth";
import { Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { InPlaceTopup } from "@/components/market/in-place-topup";
import { ApiError, changeShareRental, shareRentalQuotas } from "@/lib/api";
import { suggestedTopupAmount, formatUnitsCentsDown } from "@/lib/market-wallet-money";
import { formatQuotaPicos, formatUsdLimit } from "@/lib/share-value-quota";
import type { MarketWalletQuoteFunding, RentalQuota, RentalAddonOrder, ShareMarketSubscription } from "@/lib/types";
import { compactTokens } from "@/lib/utils";
import { shareTrialSummary } from "@/lib/share-trial";

const Quotas = React.createContext<{ rows: RentalQuota[]; failed: boolean; refresh: () => void }>({
  rows: [],
  failed: false,
  refresh: () => {},
});

// The parent is remounted on login-context changes. One request serves the
// whole page, including a concurrently open rental detail.
export function RentalQuotaProvider({
  enabled,
  revision,
  children,
}: {
  enabled: boolean;
  revision: number;
  children: React.ReactNode;
}) {
  const [rows, setRows] = React.useState<RentalQuota[]>([]);
  const [failed, setFailed] = React.useState(false);
  const [key, refresh] = React.useReducer((n) => n + 1, 0);
  React.useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    let loading = false;
    async function load() {
      if (loading || document.hidden) return;
      loading = true;
      try {
        const result = await shareRentalQuotas(controller.signal);
        if (!controller.signal.aborted) {
          setRows(result);
          setFailed(false);
        }
      } catch {
        if (!controller.signal.aborted) {
          setFailed(true);
          setRows((previous) => previous.map((q) => ({ ...q, slots: 0, fresh: false, state: "stale" })));
        }
      } finally {
        loading = false;
      }
    }
    void load();
    const timer = window.setInterval(load, 15_000);
    document.addEventListener("visibilitychange", load);
    return () => {
      controller.abort();
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", load);
    };
  }, [enabled, revision, key]);
  return <Quotas.Provider value={{ rows: enabled ? rows : [], failed: enabled && failed, refresh }}>{children}</Quotas.Provider>;
}

function money(cents: number) {
  return "$" + (cents / 100).toFixed(2);
}

export function RentalQuotaPanel({
  shareId,
  lease,
  detail = false,
  onChanged,
}: {
  shareId: string;
  lease?: ShareMarketSubscription;
  detail?: boolean;
  onChanged?: () => void;
}) {
  const { locale, t } = useLocaleText();
  const { session } = useAuth();
  const { rows, failed, refresh } = React.useContext(Quotas);
  const q = rows.find((row) => row.shareId === shareId && (!lease || lease.id === row.id));
  const [choice, setChoice] = React.useState<{
    id: string;
    key: string;
    label: string;
    action: "activate" | "addons" | "change-plan";
    body: object;
  }>();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const [funding, setFunding] = React.useState<MarketWalletQuoteFunding>();
  const [charging, setCharging] = React.useState(false);
  const lock = React.useRef(false);
  const zh = locale.startsWith("zh");
  const tr = (cn: string, en: string) => (zh ? cn : en);
  if (!q) {
    return failed ? (
      <div data-no-row-drawer role="status" className="flex items-center gap-2 text-xs text-amber-800">
        {tr("暂时无法读取租用额度", "Rental balance unavailable")}
        <Button size="sm" className="h-9" variant="outline" onPress={refresh}>
          {t("common.retry")}
        </Button>
      </div>
    ) : null;
  }
  const date = (v: number) =>
    new Date(v).toLocaleString(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const format = (v?: string) =>
    v == null ? "—" : q.unit === "picos" ? formatQuotaPicos(v) : compactTokens(Number(v), locale) + " Tokens";
  const addon = q.plan?.addon;
  const period = q.period;
  const current = choice?.id === q.id ? choice : undefined;
  const start = (action: NonNullable<typeof choice>["action"], label: string, body: object) => {
    const key = action === "addons" ? q.purchaseKey : q.id;
    if (!key) return;
    setChoice({ id: q.id, action, label, body, key });
    setError("");
    setFunding(undefined);
  };
  const submit = async () => {
    if (!current || lock.current) return;
    const auth = readAuthState();
    lock.current = true;
    setBusy(true);
    setError("");
    try {
      await changeShareRental(
        current.id,
        current.action,
        current.action === "addons" ? { ...current.body, requestKey: current.key } : current.body,
      );
      if (!sameLoginContext(auth, readAuthState())) return;
      if (session?.user?.id) notifyMarketBalanceChanged(session.user.id);
      setChoice(undefined);
      setFunding(undefined);
      refresh();
      onChanged?.();
    } catch (e) {
      if (!sameLoginContext(auth, readAuthState())) return;
      if (e instanceof ApiError && e.code === "MARKET_WALLET_REQUIRED" && e.details?.shortfallUnits) {
        setFunding(e.details as MarketWalletQuoteFunding);
      } else {
        setError(e instanceof Error ? e.message : String(e));
        refresh();
      }
    } finally {
      lock.current = false;
      setBusy(false);
    }
  };
  const warning = {
    unavailable:
      q.issue === "offline"
        ? tr("Client 已离线", "Client offline")
        : ["share_tokens_exhausted", "share_exhausted"].includes(q.issue ?? "")
          ? tr("Share 总额度已用尽", "Share allowance exhausted")
          : q.issue === "billing_resume_pending"
            ? tr("正在同步新额度", "Updating allowance")
            : tr("服务暂不可用", "Service unavailable"),
    stale: failed
      ? tr("暂时无法读取租用额度", "Rental balance unavailable")
      : tr("等待 Client 同步额度", "Awaiting Client quota sync"),
    trial: tr("试用中", "Trial"),
    applying: tr("等待 Client 确认", "Awaiting Client confirmation"),
    busy: tr("请求结算中", "Requests settling"),
    low: tr("额度即将用尽", "Low balance"),
    exhausted: tr("本期额度已用尽", "Allowance exhausted"),
    ready: "",
  }[q.state];
  const amount = addon ? addon.amount + (q.unit === "picos" ? "000000" : "") : "";
  const accessible = q.fresh && ["ready", "low", "exhausted"].includes(q.state);
  return (
    <div
      data-no-row-drawer
      className="grid w-full min-w-0 gap-1.5 text-xs text-slate-700"
      onClick={(event) => event.stopPropagation()}
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        {q.plan?.name && <strong className="break-all">{q.plan.name}</strong>}
        {warning && (
          <span role="status" className="font-medium text-amber-800">
            {warning}
          </span>
        )}
        {!detail && q.phase === "trial" && lease && <span>{shareTrialSummary(lease, locale, t)}</span>}
        {q.fresh && q.phase !== "trial" && q.limit && (
          <span className="tabular-nums">
            {tr("我的剩余", "My balance")} <b>{format(q.remaining)}</b>
          </span>
        )}
        {q.state === "stale" && (
          <Button size="sm" className="h-9" variant="outline" onPress={refresh}>
            {t("common.retry")}
          </Button>
        )}
      </div>
      {q.fresh && q.limit && q.phase !== "trial" && (
        <>
          <progress
            aria-label={tr("基础额度已用", "Base used")}
            className="h-1 w-full accent-slate-600"
            max={Number(q.limit)}
            value={Math.min(Number(q.used), Number(q.limit))}
          />
          <div className="flex flex-wrap gap-x-2 text-[11px]">
            <span>
              {tr("基础已用", "Base used")} {format(Number(q.used) > Number(q.limit) ? q.limit : q.used)} /{" "}
              {format(q.limit)}
            </span>
            {!!Number(q.extra) && (
              <span>
                {tr("加量剩余", "Extra left")} {format(q.extra)}
              </span>
            )}
            {!!Number(q.pending) && (
              <span>
                {tr("预留", "Pending")} {format(q.pending)}
              </span>
            )}
            {q.resetMs && (!period || q.resetMs < period.endMs || period.autoRenew) && (
              <span>
                {tr("重置", "Reset")} {date(q.resetMs)}
              </span>
            )}
          </div>
        </>
      )}
      {detail && q.syncedAtMs > 0 && (
        <span>
          {tr("同步于", "Synced")} {date(q.syncedAtMs)}
        </span>
      )}
      {!current && accessible && addon && period && q.slots > 0 && q.purchaseKey && (
        <Button
          variant="outline"
          className="h-9 w-fit"
          onPress={() =>
            start(
              "addons",
              tr("增加 ", "Add ") +
                format(amount) +
                " · " +
                money(addon.priceMinor) +
                " · " +
                tr("有效至 ", "Ends ") +
                date(period.endMs),
              { periodId: period.id, priceMinor: addon.priceMinor, amount },
            )
          }
        >
          {tr("加量", "Add allowance")} +{format(amount)} · {money(addon.priceMinor)}
        </Button>
      )}
      {detail && accessible && !current && addon && period && (
        <span className="text-xs text-slate-600">
          {q.slots > 0
            ? tr(
                "本期还可购买 " + q.slots + " 包，每人限 " + addon.perPeriod + " 包",
                "Up to " + q.slots + " more this period, limit " + addon.perPeriod,
              )
            : Number(q.pending) > 0
              ? tr("请求结算完成后可重新查看加量库存", "Check again after pending requests settle")
              : period.endMs <= Date.now() + 60_000
                ? tr("本期即将结束，已停止加量", "Purchases close one minute before expiry")
                : tr("本期达到限购数量或暂时没有库存", "Period limit reached or no packs in stock")}
        </span>
      )}
      {!current && detail && lease && q.canActivate && q.state === "trial" && (
        <Button
          variant="outline"
          className="h-9 w-fit"
          onPress={() =>
            start(
              "activate",
              tr("结束试用，立即开通付费服务", "End trial and start paid service") +
                " · " +
                money(lease.cyclePriceMinor ?? lease.dailyRateMinor ?? 0),
              {},
            )
          }
        >
          {tr("立即转付费", "Start paid service")}
        </Button>
      )}
      {detail &&
        period &&
        q.change &&
        !current &&
        (q.change.selected || (accessible && q.change.options.length > 0)) && (
          <details>
            <summary className="cursor-pointer py-2 font-medium">
              {tr("下期换套餐", "Change next period")} · {date(period.endMs)}
            </summary>
            <div className="grid gap-1">
              {q.change.options.map((o) => {
                const selected = o.id === q.change?.selected;
                const label = [
                  o.plan.name,
                  o.usd ? formatUsdLimit(o.usd) : o.tokens ? compactTokens(o.tokens, locale) + " Tokens" : "∞",
                  t("shareMarket.parallelShort", { value: o.parallel ?? "∞" }),
                  money(o.price),
                ]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <div className="flex flex-wrap items-center justify-between gap-1" key={o.id}>
                    <span>{label}</span>
                    {selected ? (
                      <b>{tr("已预约", "Reserved")}</b>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        className="h-9"
                        onPress={() =>
                          start("change-plan", date(period.endMs) + " · " + label, {
                            periodId: period.id,
                            seatId: o.id,
                            revision: o.revision,
                          })
                        }
                      >
                        {tr("预约", "Reserve")}
                      </Button>
                    )}
                  </div>
                );
              })}
              {q.change.selected && (
                <Button
                  variant="outline"
                  className="h-9"
                  onPress={() =>
                    start("change-plan", tr("取消换档，保留原套餐", "Cancel change and keep current plan"), {
                      periodId: period.id,
                      seatId: null,
                    })
                  }
                >
                  {tr("取消换档", "Cancel change")}
                </Button>
              )}
            </div>
          </details>
        )}
      {current && (
        <div className="grid gap-2 rounded-lg border border-slate-300 p-2">
          <strong>{current.label}</strong>
          {current.action === "change-plan" && (
            <span>
              {tr(
                "续费时生效，本期额度和费用不变。下一期按预约套餐价格扣款。",
                "Effective upon renewal at the new price. This period is unchanged.",
              )}
            </span>
          )}
          {current.action === "addons" && (
            <span>
              {tr(
                "优先用基础额度，不自动续购。到期后未使用部分按比例退回平台余额。",
                "Base first. No auto-purchase. Unused value returns to your wallet at expiry.",
              )}
            </span>
          )}
          {error && (
            <p role="alert" className="text-rose-800">
              {error}
            </p>
          )}
          {funding && (
            <InPlaceTopup
              active
              purpose={current.label}
              idPrefix={"quota-" + current.key}
              requiredUnits={(BigInt(funding.availableUnits) + BigInt(funding.shortfallUnits)).toString()}
              suggestedAmount={suggestedTopupAmount(funding.shortfallUnits)}
              onBusyChange={setCharging}
              onFunded={() => {
                setFunding(undefined);
                refresh();
              }}
            />
          )}
          <div className="flex gap-2">
            <Button
              variant="outline"
              className="h-9"
              isDisabled={busy || charging}
              onPress={() => setChoice(undefined)}
            >
              {t("common.cancel")}
            </Button>
            {!funding && (
              <Button className="h-9" variant="primary" isDisabled={busy} onPress={() => void submit()}>
                {tr("确认", "Confirm")}
              </Button>
            )}
          </div>
        </div>
      )}
      {detail && <RentalAddonHistory orders={q.orders} />}
    </div>
  );
}

export function RentalAddonHistory({ orders }: { orders?: RentalAddonOrder[] }) {
  const { locale } = useLocaleText();
  if (!orders?.length) return null;
  const tr = (cn: string, en: string) => (locale.startsWith("zh") ? cn : en);
  const date = (ms: number) =>
    new Date(ms).toLocaleString(locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  return (
    <details className="text-xs text-slate-700">
      <summary className="cursor-pointer py-2">
        {tr("加量记录", "Add-ons")} ({orders.length})
      </summary>
      <ul className="grid gap-2">
        {orders.map((o) => {
          const format = (v: string) =>
            o.unit === "picos" ? formatQuotaPicos(v) : compactTokens(Number(v), locale) + " Tokens";
          const status =
            o.status === "settled"
              ? o.refundedUnits
                ? tr("已退回 ", "Refunded ") + formatUnitsCentsDown(String(o.refundedUnits), "$", locale)
                : tr("已结算", "Settled")
              : o.status === "failed"
                ? tr("未生效，已释放预占", "Not applied, hold released")
                : o.status === "pending"
                  ? tr("已预占，待确认", "Funds held, awaiting confirmation")
                  : o.endMs <= Date.now()
                    ? tr("待结算", "Settling")
                    : tr("已生效", "Active");
          return (
            <li key={o.id} className="grid gap-1 border-t border-slate-300 pt-2 tabular-nums">
              <div className="flex flex-wrap justify-between gap-1">
                <span>
                  {format(o.used)} / {format(o.amount)} · {money(o.priceMinor)}
                </span>
                <strong>{status}</strong>
              </div>
              <span>
                {date(Date.parse(o.createdAt))} – {date(o.endMs)}
              </span>
              <span className="select-all break-all text-slate-600">
                {tr("订单号", "Order")} {o.id}
              </span>
            </li>
          );
        })}
      </ul>
    </details>
  );
}
