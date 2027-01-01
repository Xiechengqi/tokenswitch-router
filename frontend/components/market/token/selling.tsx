"use client";
import { SellerClaims, type ClaimFeed } from "../claims";

import {
  byRequests,
  canKeepGrant,
  isListed,
  lead,
  listingParallel,
  listingSelection,
  mustRenew,
  offerNote,
  offerPrice,
  offersOf,
  offerText,
  officialOffers,
  recentOffers,
  supplyGroups,
  supplyState,
  targetId,
} from "./supply-state";
import { searchReason } from "./search";
import { SearchToggle } from "./search-toggle";
import { trialDefault } from "./selling-models";
import { SellingTrialRow } from "./selling-trial-row";
import type { SupplyFeed } from "./selling-trials";
import { limitText, periodNames, UsageEvidence, type SellerContext } from "./selling-rows";
import { SellingTable } from "./selling-table";
import { apiIds, apiNames } from "./endpoints";
import {
  previewValueQuota,
  quotaConversionInput,
  quotaConversionNeeded,
  parseInitialValueUsage,
  valuePreviewBlocker,
} from "@/lib/share-value-quota";
import * as React from "react";
import { sellerPrice } from "./pricing";
import { Alert, Button } from "@heroui/react";
import { CalendarClock, Coins, Gauge, ReceiptText, Tag, Wallet } from "lucide-react";
import { ScheduleRow, useSchedule } from "./schedule-editor";
import type { ScheduleEdit } from "./schedule";
import { endMs, endOf, inText, suggestionText, type End } from "./listing-end";
import { replaceCurrentSearch } from "@/lib/url-search";
import { useAuth } from "@/components/auth/auth-provider";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { BuyersWaiting } from "@/components/market/alerts/demand";
import { useSellerStart } from "@/components/market/seller-start";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { PendingEarnings, SellingTabs } from "./orders";
import { RentalStat } from "@/components/dashboard/share-market/rental-ui";
import { ApiError } from "@/lib/api";
import { millionsInputToTokens, tokensToMillionsInput, validTokenMillionsInput } from "@/lib/token-units";
import { microsToUsdInput, parseUsdLimit } from "@/lib/share-value-quota";
import type { ShareTokenPeriod, ShareUserPolicy } from "@/lib/types";
import {
  api,
  date,
  Dialog,
  Provider,
  field,
  modelName,
  More,
  money,
  money2,
  muted,
  OfficialPriceLine,
  requestText,
  providerName,
  sum,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type Catalog,
  type Ledger,
  type Supply,
} from "./common";

type Draft = {
  usd: boolean;
  used: string;
  reason: string;
  amount: string;
  period: ShareTokenPeriod;
  parallel: string;
  end: End;
};

function draftOf(s: Supply): Draft {
  const p = s.policy;
  return {
    usd: !!p?.valueQuota,
    used: "",
    reason: "",
    amount: p?.valueQuota ? microsToUsdInput(p.valueQuota.limitUsdMicros) : tokensToMillionsInput(p?.tokenLimit),
    period: p?.tokenPeriod ?? "lifetime",
    parallel: listingParallel(s),
    end: endOf(s),
  };
}

/** The policy a draft stands for, or null while a field is invalid. */
function policyOf(s: Supply, d: Draft): ShareUserPolicy | null {
  const usd = d.usd;
  const value = usd ? parseUsdLimit(d.amount) : undefined;
  const parallel = d.parallel ? Number(d.parallel) : undefined;
  if (value ? !value.ok : d.amount && !validTokenMillionsInput(d.amount)) return null;
  if (parallel !== undefined && (!Number.isInteger(parallel) || parallel < 1 || parallel > 10000)) return null;
  const expiresAt = endMs(s, d.end);
  if (expiresAt === null) return null;
  return {
    ...s.policy,
    valueQuota:
      usd && value?.ok
        ? {
            tariffPolicyId: "api-equivalent-v2",
            unpricedUsage: "reject",
            ...s.policy?.valueQuota,
            limitUsdMicros: value.micros,
          }
        : undefined,
    parallelLimit: parallel,
    tokenLimit: usd ? undefined : (millionsInputToTokens(d.amount) ?? undefined),
    tokenPeriod: d.amount ? d.period : "lifetime",
    expiresAt,
    tokenPeriodAnchorAtMs: s.policy?.tokenPeriod === d.period ? s.policy.tokenPeriodAnchorAtMs : undefined,
  };
}

function TermFields({ s, draft, set }: { s: Supply; draft: Draft; set: (d: Draft) => void }) {
  const w = useWords();
  const parallelHelp = React.useId();
  const usd = draft.usd;
  const names = periodNames(w);
  const fixed = false;
  const badAmount = usd ? !parseUsdLimit(draft.amount).ok : !!draft.amount && !validTokenMillionsInput(draft.amount);
  const label = "grid min-w-0 gap-1 text-xs text-slate-600";
  return (
    <div className="grid min-w-0 gap-3">
      <label className={label}>
        {w("共用额度单位", "Shared limit unit")}
        <select
          className={field}
          value={usd ? "usd" : "tokens"}
          onChange={(e) => set({ ...draft, usd: e.target.value === "usd", amount: "", used: "", reason: "" })}
        >
          <option value="tokens">Token</option>
          <option value="usd">{w("美元（按官方价）", "USD at list price")}</option>
        </select>
      </label>
      {((usd && !s.policy) ||
        quotaConversionNeeded(s.policy ? { policy: s.policy } : undefined, {
          tokenPeriod: draft.period,
          valueQuota: usd
            ? { tariffPolicyId: s.policy?.valueQuota?.tariffPolicyId ?? "api-equivalent-v2", limitUsdMicros: "1" }
            : undefined,
        })) && (
        <More label={w("已用额度与转换", "Usage and conversion")}>
          <p className={muted}>
            {w(
              "留空沿用账本记录。手动校准需填写依据，不可低于实际用量。",
              "Leave blank to keep recorded usage. A correction needs a reason and cannot be below observed usage.",
            )}
          </p>
          <input
            className={field + " w-full"}
            aria-label={w("已用额度", "Used quota")}
            placeholder={usd ? "USD" : "M tokens"}
            inputMode="decimal"
            value={draft.used}
            onChange={(e) => set({ ...draft, used: e.target.value })}
          />
          <input
            className={field + " w-full"}
            placeholder={w("校准依据", "Reason")}
            value={draft.reason}
            onChange={(e) => set({ ...draft, reason: e.target.value })}
          />
        </More>
      )}
      <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,6.5rem)] gap-2">
        <label className={label}>
          {usd ? w("额度上限（$）", "Limit ($)") : w("额度上限（百万 Token）", "Limit (M tokens)")}
          <input
            className={field + " w-full"}
            inputMode="decimal"
            value={draft.amount}
            placeholder={w("不限", "Unlimited")}
            aria-invalid={badAmount}
            onChange={(e) => set({ ...draft, amount: e.target.value.trim() })}
          />
        </label>
        <label className={label}>
          {w("周期", "Window")}
          <select
            className={field + " w-full disabled:bg-slate-50 disabled:text-slate-500"}
            value={draft.amount ? draft.period : "lifetime"}
            disabled={fixed || !draft.amount}
            onChange={(e) => set({ ...draft, period: e.target.value as ShareTokenPeriod })}
          >
            {(Object.keys(names) as ShareTokenPeriod[])
              .filter(
                (id) =>
                  id === draft.period ||
                  ["lifetime", "day", "week", "calendarMonth"].includes(id) ||
                  (id === "accountReset" && s.periods?.includes(id)),
              )
              .map((id) => (
                <option key={id} value={id}>
                  {names[id]}
                </option>
              ))}
          </select>
        </label>
      </div>
      {badAmount ? (
        <p className="text-xs text-rose-700">
          {w("请输入大于零的数字，最多六位小数。", "Enter a number above zero with up to six decimals.")}
        </p>
      ) : null}
      <div className="grid min-w-0">
        <label className={label}>
          {w("并发", "Parallel")}
          <input
            type="number"
            min="1"
            max="10000"
            className={field + " w-full"}
            aria-describedby={parallelHelp}
            value={draft.parallel}
            placeholder={w("不限", "No limit")}
            onChange={(e) => set({ ...draft, parallel: e.target.value })}
          />
        </label>
        <p id={parallelHelp} className={"mt-1 " + muted}>
          {w(
            "同时能接几个请求。设为 1 时，一个长回答期间不接其他单。",
            "How many requests you can take at once. At 1, you can’t take another order until a long reply finishes.",
          )}
        </p>
      </div>
    </div>
  );
}

/** The settings of one listing open one at a time. */
const LISTING_ROWS = "tm-listing";

/** When the listing ends by itself, with the result spelled out. */
function EndRow({ s, end, set }: { s: Supply; end: End; set: (end: End) => void }) {
  const w = useWords();
  const at = endMs(s, end);
  const reason = suggestionText(w, s);
  const last = s.shareExpiresAt;
  // Far-off Share dates stand for "permanent".
  const shareEnd = last && last < Date.now() + 5 * 365 * 86400000 ? date(last) : "";
  const modes = [
    ["never", w("不自动下架", "Keep listed")] as const,
    ...(reason ? [["auto", reason] as const] : []),
    ["at", w("指定时间", "Pick a time")] as const,
  ];
  return (
    <DetailDisclosure
      group={LISTING_ROWS}
      icon={CalendarClock}
      title={
        at
          ? date(at) + w(" 自动下架", " · ends automatically")
          : at === null
            ? w("选择自动下架时间", "Pick an end time")
            : w("不自动下架", "Stays listed")
      }
      hint={
        at ? (
          inText(w, at - (s.serverNowMs ?? Date.now())) +
          w("停止接新单，进行中的请求照常完成", " new orders stop. Running requests finish")
        ) : at === null ? (
          <span className="text-rose-800">{w("请选择晚于现在的时间", "It must be in the future")}</span>
        ) : shareEnd ? (
          w("一直接单，直到你下架或 Share 到期（", "Until you unlist or the Share expires (") + shareEnd + w("）", ")")
        ) : (
          w("一直接单，直到你手动下架", "Until you unlist it")
        )
      }
    >
      <div className="grid min-w-0 gap-2">
        <div role="group" aria-label={w("自动下架", "Listing end")} className="flex min-w-0 flex-wrap gap-1">
          {modes.map(([mode, text]) => (
            <button
              key={mode}
              type="button"
              aria-pressed={end.mode === mode}
              className={tab(end.mode === mode) + " grow justify-center !px-2"}
              onClick={() => set({ ...end, mode })}
            >
              {text}
            </button>
          ))}
        </div>
        {end.mode === "at" ? (
          <input
            type="datetime-local"
            aria-label={w("自动下架时间", "End time")}
            aria-invalid={at === null}
            className={field + " w-full"}
            value={end.at}
            onChange={(e) => set({ mode: "at", at: e.target.value })}
          />
        ) : null}
      </div>
    </DetailDisclosure>
  );
}

type Selection = Pick<Supply, "api" | "supplier" | "model" | "quote" | "follow">;
type Send = (
  s: Supply,
  remove: boolean,
  policy?: ShareUserPolicy,
  scheduleEdit?: ScheduleEdit,
  choices?: Selection[],
  draft?: Draft,
  revision?: number,
  allowWebSearch?: boolean,
  allowTrial?: boolean,
) => void;

export function Selling({
  authed,
  catalog,
  version,
  refresh,
  openEarnings,
}: {
  authed: boolean;
  catalog: Catalog;
  version: number;
  refresh: () => void;
  openEarnings: () => void;
}) {
  const w = useWords();
  const sellerId = useAuth().session?.user?.id;
  const [tick, reload] = React.useReducer((n) => n + 1, 0);
  const feedback = useData<ClaimFeed>(authed ? "me/claims" : null, version + tick, 30_000);
  const supply = useData<SupplyFeed>(authed ? "me/supply" : null, version + tick, 15000);
  const feed = supply.data;
  React.useEffect(() => {
    if (!feed?.serverNowMs) return;
    const next = Math.min(...Object.values(feed.schedules ?? {}).map((s) => s.nextTransitionMs ?? Infinity));
    const delay = next - feed.serverNowMs;
    const timer = delay > 0 && delay <= 15000 ? setTimeout(reload, delay + 50) : undefined;
    const visible = () => {
      if (!document.hidden) reload();
    };
    document.addEventListener("visibilitychange", visible);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [feed]);
  const earnings = useData<Ledger>(authed ? "me/earnings?summaryOnly=true" : null, version, 30000);
  const [selected, select] = React.useState<{ s: Supply; remove: boolean; add?: string[] }>();
  const pendingId = React.useRef<{ request: string; id: string } | null>(null);
  const submit = useAction();
  const groups = supplyGroups(feed);
  const all = [...groups.values()];
  const [notice, setNotice] = React.useState("");
  const focused = React.useRef(false);
  React.useEffect(() => {
    if (!feed || focused.current) return;
    focused.current = true;
    const id = new URLSearchParams(location.search).get("share");
    if (!id) return;
    const list = groups.get(id);
    const s = list && lead(list);
    if (s && !s.stopped && s.reason !== "syncing" && (s.authorized || s.available)) select({ s, remove: false });
    else
      setNotice(
        w("暂时无法设置这张 Share，请核对登录账号和挂售条件。", "Check the seller login and Share eligibility."),
      );
    replaceCurrentSearch((q) => q.delete("share"));
  }, [feed, groups, w]);
  const mine = all.filter(isListed);
  const stuck = mine.filter((g) => {
    const s = lead(g);
    return !["model_mismatch", "health"].includes(s.reason) && !!supplyState(w, s.reason, s).fix;
  });
  const totals = earnings.data?.summary;
  const hasShares = !!all.length || !!Object.keys(feed?.schedules ?? {}).length;
  const { guide, hasSales } = useSellerStart("token", {
    enabled: !authed || !!(feed && totals),
    hasShares,
    hasListings: !!mine.length,
    hasEarnings: !!totals?.length,
    commissionBps: catalog.email ? catalog.commissionBps : undefined,
    refreshShares: reload,
    version,
  });
  const today = totals?.reduce((n, t) => n + t.todayRequests, 0);
  // What this seller can sell, at the price of the supplier behind it.
  const sold = all.flat().filter((s) => s.reason !== "model_mismatch" && (s.authorized || s.available));
  const changes = all.flatMap(([s]) => recentOffers(s));
  const official = new Map(all.flatMap(([s]) => Object.entries(officialOffers(s) ?? {})));
  const priced = catalog.models.filter(
    (m) => m.price && sold.some((s) => s.model === m.model && s.providerType === m.supplier),
  );
  const prices = (priced.length ? priced : catalog.models)
    .map((m) => m.coefficientPpm)
    .sort((a, b) => a - b);
  const send: Send = (s, remove, policy, scheduleEdit, choices, draft, revision, allowWebSearch, allowTrial) =>
    submit.run(async () => {
      if (!remove && !catalog.email) throw Error(w("请先刷新市场报价。", "Refresh the catalog first."));
      if (!remove && (!s.schedule || (!policy && !scheduleEdit && allowTrial == null)))
        throw Error(w("请刷新后核对时段。", "Refresh to verify hours."));
      const routerOnly = !remove && !policy;
      const request = JSON.stringify([
        s.shareId,
        remove,
        s.configRevision,
        s.grantRevision,
        policy,
        scheduleEdit,
        choices,
        draft,
        revision,
        allowWebSearch,
        allowTrial,
      ]);
      let conversion, initialization;
      if (
        policy &&
        draft &&
        (policy.valueQuota || quotaConversionNeeded(s.policy ? { policy: s.policy } : undefined, policy))
      ) {
        const email = catalog.email;
        const preview = await previewValueQuota(s.shareId, s.configRevision, { [email]: policy });
        const row = preview.rows.find((r) => r.email === email);
        if (!row || valuePreviewBlocker(preview))
          throw Error(
            w("无法确认当前额度账本，请检查周期和 Client 状态。", "Cannot verify this quota window. Check the Client."),
          );
        conversion = quotaConversionInput(row, { amount: draft.used, reason: draft.reason });
        const initial = parseInitialValueUsage(preview, email, conversion ? "" : draft.used, draft.reason, !!s.policy);
        if (!initial.ok) throw Error(w("请核对已用额度和校准依据。", "Check the usage amount and reason."));
        initialization = initial.initialization;
      }
      if (pendingId.current?.request !== request) pendingId.current = { request, id: crypto.randomUUID() };
      setNotice("");
      const reply = await api<{ status: string }>(
        "me/supply/" + encodeURIComponent(s.shareId) + (routerOnly ? "/schedule" : ""),
        remove ? "DELETE" : "PUT",
        {
          configRevision: s.configRevision,
          grantRevision: s.grantRevision,
          operationId: pendingId.current.id,
          ...(policy
            ? { revision, ...(choices ? { selected: choices, allowWebSearch } : { preserveScope: true }), conversion, initialization }
            : {}),
          policy,
          allowTrial,
          scheduleEdit,
        },
      ).catch((e) => {
        if (e instanceof ApiError && e.status === 422) {
          // A rejected Client edit has a permanent receipt. Reopen with
          // the pending calendar revision and a fresh operation id.
          pendingId.current = null;
          reload();
          throw Error(
            w(
              "Client 未确认挂售。请核对提示，重新打开设置后再保存。",
              "Client rejected the edit. Review the message and reopen settings before saving.",
            ) +
              " " +
              e.message,
          );
        }
        if (e instanceof Error && e.message.includes("schedule_changed")) {
          reload();
          throw Error(
            w(
              "时段或授权已更新。已保留本次草稿，请核对后重新打开设置。",
              "Hours or grant changed. Your draft is here for review. Reopen settings to reload.",
            ),
          );
        }
        if (e instanceof Error && e.message.includes("schedule_no_coverage")) {
          reload();
          throw Error(
            w(
              "自动下架前没有可用时段，请调整时段或下架时间。",
              "No window before the listing ends. Change the hours or the end.",
            ),
          );
        }
        throw e;
      });
      if (reply.status === "stopped")
        setNotice(w("已停止接单，授权移除进度见列表。", "New orders stopped. See the list for removal status."));
      else if (reply.status === "pending")
        setNotice(w("等待 Client 确认，确认前不会接单。", "Awaiting Client approval before accepting orders."));
      else if (reply.status !== "applied") {
        pendingId.current = null;
        reload();
        throw Error(w("授权未完成，请核对后重试。", "Check the listing and retry the grant."));
      }
      pendingId.current = null;
      select(undefined);
      refresh();
    });
  const seller: SellerContext = {
    fee: catalog.commissionBps,
    totals,
    email: catalog.email,
    version,
    busy: submit.busy,
    canList: !!catalog.email,
    suggestions: catalog.models.map((m) => m.model),
    reload,
    edit: (s, remove, add) => {
      submit.clear();
      select({ s, remove, add });
    },
  };
  const error = supply.error || earnings.error || (!selected && submit.error);
  return (
    <div className="grid min-w-0 gap-5">
      {feedback.error && <Alert status="danger">{feedback.error}</Alert>}
      <SellerClaims market="token" items={feedback.data?.items} refresh={refresh} />
      {guide}
      <BuyersWaiting market="token" />
      {notice ? <Alert status="accent">{notice}</Alert> : null}
      {hasSales && <>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <SellingTabs earnings={false} choose={(earnings) => earnings && openEarnings()} />
          <span className={"ml-auto " + muted}>{w("按 UTC 日期统计", "Days in UTC")}</span>
          <MarketRefreshButton busy={supply.loading || earnings.loading} onRefresh={refresh} />
        </div>
        <dl className="grid min-w-0 grid-cols-2 gap-2 [overflow-wrap:anywhere] lg:grid-cols-4">
          <RentalStat
            icon={Tag}
            label={w("到手价", "You receive")}
            value={prices.length ? sellerPrice(prices[0], catalog.commissionBps, w, prices[prices.length - 1]) : "—"}
            hint={
              catalog.email
                ? w("按官方价算，已扣服务费", "After the fee of") + " " + catalog.commissionBps / 100 + "%"
                : w("报价暂不可用", "Pricing unavailable")
            }
          />
          <RentalStat
            icon={Coins}
            label={w("今日净收益", "Net today")}
            value={totals ? money2(sum(totals, "todayUnits")) : "—"}
            exact={totals && money(sum(totals, "todayUnits"))}
            hint={today === undefined ? undefined : requestText(w, today)}
          />
          <RentalStat
            icon={Wallet}
            label={w("本月净收益", "Net this month")}
            value={totals ? money2(sum(totals, "monthUnits")) : "—"}
            exact={totals && money(sum(totals, "monthUnits"))}
          />
          <PendingEarnings rows={totals} />
        </dl>
      </>}
      {feed && sellerId && (
        <SellingTrialRow key={sellerId} seller={sellerId} groups={all} enabled={feed.trialsEnabled} submit={submit} refresh={refresh} />
      )}
      {error ? <Alert status="danger">{error}</Alert> : null}
      {feed && feed.scheduleVersion !== 1 && (
        <Alert status="warning">
          {w(
            "请升级 Router 并刷新页面，确认接单时段后再挂售。",
            "Upgrade the Router and refresh to verify selling hours.",
          )}
        </Alert>
      )}
      {feed && (hasShares || hasSales) ? (
        <SellingTable groups={all} stuck={stuck} version={version + tick} seller={seller} />
      ) : null}
      <DetailRows>
        {priced.length ? (
          <DetailDisclosure
            icon={Tag}
            title={w("各模型到手单价", "What you receive per model")}
            hint={w("已扣服务费", "After the platform fee")}
          >
            <div className="grid min-w-0 gap-5 sm:grid-cols-2 lg:grid-cols-3">
              {priced.map((m) => (
                <div key={m.supplier + "/" + m.model} className="min-w-0">
                  <h4 className="break-words text-sm font-medium">{modelName(m.model)}</h4>
                  <p className={"mb-1 flex min-w-0 items-center gap-1.5 " + muted}>
                    <Provider id={m.supplier} />
                  </p>
                  <p className="mb-1 text-xs tabular-nums text-slate-700 [overflow-wrap:anywhere]">
                    {offerPrice(w, m.coefficientPpm, catalog.commissionBps,
                      changes.find((v) => v.model === m.model && v.supplier === m.supplier && v.toPpm === m.coefficientPpm))}
                  </p>
                  <OfficialPriceLine change={official.get(m.model)} />
                  <Tariff price={m.price} ppm={m.coefficientPpm} netBps={10000 - catalog.commissionBps} />
                </div>
              ))}
            </div>
          </DetailDisclosure>
        ) : null}
        <DetailDisclosure
          icon={ReceiptText}
          title={w("额度与收益怎么算", "How limits and income work")}
          hint={w("所有买家共用你设定的额度", "All buyers share the limits you set")}
        >
          <ul className={"grid list-disc gap-1 pl-4 " + muted}>
            <li>
              {w(
                "收益是买家实付减去服务费。上游失败的请求不收费，买家余额不足的差额不补付。",
                "Income is what the buyer paid minus the fee. Failed requests are free and shortfalls are not made up.",
              )}
            </li>
            <li>{w("美元额度按官方价扣减。", "Dollar limits count list price.")}</li>
            <li>
              {w(
                "你可以为每个挂售开启联网搜索。只收成功搜索的费用，不会用你的账号生成图片。",
                "You can allow web search for each listing. Only successful searches are billed. Buyers cannot generate images with your account.",
              )}
            </li>
            <li>
              {w(
                "挂售后一直接单，直到你下架或 Share 到期。只想卖本期额度，可在挂售设置中选「上游额度重置时」自动下架。",
                "A listing stays up until you unlist it or the Share expires. To sell only this quota period, end it at the upstream reset.",
              )}
            </li>
          </ul>
        </DetailDisclosure>
      </DetailRows>
      {selected ? (
        <Limits
          key={selected.s.shareId + selected.remove}
          list={groups.get(selected.s.shareId) ?? []}
          revision={feed?.revision}
          fee={catalog.commissionBps}
          s={selected.s}
          remove={selected.remove}
          add={selected.add}
          busy={submit.busy}
          error={submit.error}
          close={() => {
            submit.clear();
            select(undefined);
          }}
          send={send}
        />
      ) : null}
    </div>
  );
}

function Limits({
  list,
  revision,
  fee,
  s,
  remove,
  add,
  busy,
  error,
  close,
  send,
}: {
  list: Supply[];
  revision?: number;
  fee: number;
  s: Supply;
  remove: boolean;
  add?: string[];
  busy: boolean;
  error: string;
  close: () => void;
  send: Send;
}) {
  const w = useWords();
  const [confirmed, confirm] = React.useState(false);
  const [draft, set] = React.useState(() => draftOf(s));
  const policy = policyOf(s, draft);
  // The end has its own row, so a bad date never hides the limits.
  const terms = policyOf(s, { ...draft, end: { mode: "never", at: "" } });
  const schedule = useSchedule(s.shareId, s.schedule, s.serverNowMs ?? Date.now(), policy?.expiresAt, !remove);
  const different = JSON.stringify(draft) !== JSON.stringify(draftOf(s));
  // Keep the exact displayed quotes until the seller closes or confirms.
  const [offers] = React.useState(() => offersOf(list));
  const [version] = React.useState(revision);
  // Starts from what it sold before, or from everything when none of that is left.
  const renew = mustRenew(s);
  const sold = offers.filter(
    (r) =>
      r.selected ||
      (renew &&
        s.schedule?.listedScope?.some((t) => t.api === r.api && t.model === r.model && t.supplier === r.supplier)),
  );
  const initial = (!s.authorized || (renew && !sold.length) ? offers : sold).map(targetId);
  const [chosen, choose] = React.useState(() => [...new Set([...initial, ...(add ?? [])])]);
  const [follow, setFollow] = React.useState(() => offers.filter((r) => r.follow).map((r) => r.api));
  const { choices, changed: scopeChanged } = listingSelection(offers, initial, chosen, follow);
  const reason = searchReason(w, offers.filter((r) => chosen.includes(targetId(r))));
  const [trial, setTrial] = React.useState(() => trialDefault(s));
  const trialChanged = trial !== (s.schedule?.allowTrial === true);
  const previous = s.schedule?.allowWebSearch === true;
  const [search, setSearch] = React.useState(() => previous || (!s.authorized && !s.needsConsent && !s.stopped && !reason));
  // An existing consent survives a temporary price outage. It can still be switched off.
  const allowWebSearch = search && (!reason || previous);
  const changed = scopeChanged || allowWebSearch !== previous;
  const preserve = canKeepGrant(s) && !changed;
  const omitted =
    s.schedule?.listedScope?.filter(
      (t) => !offers.some((r) => r.selected && t.api === r.api && t.model === r.model && t.supplier === r.supplier),
    ) ?? [];
  const combined = !s.authorized || !!s.needsConsent || renew || different || changed;
  // A first listing starts from defaults the seller has not touched.
  const edits = JSON.stringify([draft, chosen, follow, trial, search, confirmed]);
  const [opened] = React.useState(edits);
  const disabled =
    (combined && ((!choices.length && !preserve) || !policy)) ||
    !schedule.valid ||
    (!combined && !schedule.changed && !trialChanged) ||
    (!!s.needsConsent && !confirmed);
  return (
    <Dialog
      title={
        remove
          ? !s.authorized && !s.stopped
            ? w("取消这次挂售？", "Cancel this listing?")
            : w("下架这个 Share？", "Unlist this Share?")
          : s.needsConsent
            ? w("重新授权", "Confirm again")
            : renew
              ? w("重新挂售", "List again")
              : w("挂售设置", "Listing settings")
      }
      subtitle={s.subdomain}
      dirty={!remove && (edits !== opened || schedule.changed)}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <Button
          className="h-11"
          isDisabled={busy || (!remove && disabled)}
          variant="primary"
          onPress={() =>
            send(
              s,
              remove,
              remove || !combined ? undefined : (policy ?? undefined),
              !remove && (schedule.changed || (schedule.edit?.plan.mode !== "always" && !s.authorized))
                ? schedule.edit
                : undefined,
              preserve ? undefined : choices,
              draft,
              version,
              allowWebSearch,
              !remove && (trialChanged || !s.authorized) ? trial : undefined,
            )
          }
        >
          {remove
            ? !s.authorized && !s.stopped
              ? w("确认取消挂售", "Cancel listing")
              : w("确认下架", "Unlist")
            : renew
              ? w("重新挂售", "List again")
              : s.authorized
                ? w("保存", "Save")
                : schedule.mode === "always"
                  ? w("一键挂售", "List now")
                  : w("按时段挂售", "List with hours")}
        </Button>
      }
    >
      {remove ? (
        <p>
          {!s.authorized && !s.stopped
            ? w(
                "未确认的授权即使稍后到达也不会接单。下次挂售时可核对并沿用时段。",
                "A late confirmation cannot start sales. Review the saved hours next time you list.",
              )
            : w(
                "立即停止接单。进行中的请求照常完成并结算。",
                "New orders stop now. Running requests finish and settle as usual.",
              )}
        </p>
      ) : (
        <>
          {["usage_rejected", "suspended"].includes(s.reason) && (
            <Alert status="warning">
              {supplyState(w, s.reason, s).fix}
              <UsageEvidence s={s} />
            </Alert>
          )}
          {s.needsConsent ? (
            <label className="flex items-start gap-2 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2.5 text-amber-900">
              <input type="checkbox" checked={confirmed} onChange={(e) => confirm(e.target.checked)} className="mt-1" />
              {w(
                "账号、设备或所有者已变更。我确认当前账号允许转售。",
                "The account, device or owner changed. I confirm the current account permits resale.",
              )}
            </label>
          ) : null}
          {!!omitted.length && (
            <Alert status="warning">
              {w("暂不可售", "Unavailable")} ·{" "}
              {omitted.map((t) => modelName(t.model) + " / " + apiNames[t.api]).join(", ")}。
              {preserve
                ? w("仅调整额度或时段会保留。", "Kept if you only change limits or hours.")
                : w("保存后会移除。", "Saving removes them.")}
            </Alert>
          )}
          {!offers.length && !omitted.length && (
            <Alert status="warning">
              {w("暂无符合条件的商品。可调整时段或下架。", "No eligible offers. You can change hours or unlist.")}
            </Alert>
          )}
          {apiIds.map((api) => {
            const rows = byRequests(offers.filter((x) => x.api === api));
            if (!rows.length) return null;
            const on = rows.filter((r) => chosen.includes(targetId(r))).length;
            const following = follow.includes(api);
            // One API of a Share has one supplier behind it.
            const supplier = providerName(rows[0].supplier!, w);
            return (
              <div key={api} role="group" aria-label={apiNames[api]} className="grid min-w-0 gap-2">
                <div className="flex min-w-0 items-baseline gap-2">
                  <h4 className="text-sm font-semibold text-slate-900">{apiNames[api]}</h4>
                  <span className={"tabular-nums " + muted}>
                    {on} / {rows.length}
                  </span>
                </div>
                <div className="flex min-w-0 flex-wrap gap-1.5">
                  {rows.map((row) => {
                    const id = targetId(row);
                    const picked = chosen.includes(id);
                    return (
                      <button
                        key={id}
                        type="button"
                        aria-pressed={picked}
                        title={row.model + " · " + providerName(row.supplier!, w)}
                        className={tab(picked) + " !h-auto min-h-9 min-w-0 max-w-full py-1"}
                        onClick={() => {
                          choose(picked ? chosen.filter((x) => x !== id) : [...chosen, id]);
                          if (picked && on === 1) setFollow(follow.filter((x) => x !== api));
                        }}
                      >
                        <Provider id={row.supplier!} logoOnly />
                        <span className="min-w-0 truncate">{modelName(row.model!)}</span>
                        <span className={"min-w-0 whitespace-normal tabular-nums [overflow-wrap:anywhere] " + (picked ? "text-sky-700" : "text-slate-600")}>
                          {offerText(w, row, fee)}
                        </span>
                      </button>
                    );
                  })}
                </div>
                <label className="flex min-h-9 w-fit cursor-pointer items-center gap-2 text-xs text-slate-700">
                  <input
                    type="checkbox"
                    disabled={!on}
                    checked={following}
                    onChange={(e) => setFollow(e.target.checked ? [...follow, api] : follow.filter((x) => x !== api))}
                  />
                  {w(`以后「${supplier}」新增的模型也自动挂售`, `Also sell models added to ${supplier} later`)}
                </label>
              </div>
            );
          })}
          {combined && offers.length && !choices.length && !preserve ? (
            <p role="status" className="-mt-2 text-xs text-amber-800">
              {w("至少选择一个模型。", "Choose at least one model.")}
            </p>
          ) : null}
          {offers.length ? <p className={"-mt-2 " + muted}>{offerNote(w, offers)}</p> : null}
          <SearchToggle
            label={w("允许新买家免费试用", "Allow free trials for new buyers")}
            hint={w("每个新买家最多 $0.10，你每天最多送出 $1。", "Up to $0.10 per new buyer and $1 a day across your listings.")}
            on={trial}
            disabled={busy}
            change={setTrial}
          />
          <SearchToggle
            label={w("允许买家联网搜索", "Allow buyers to search the web")}
            hint={choices.length ? reason || w(
              "用你的账号搜索，每次按官方价 × 折扣收费。",
              "Searches use your account. Each costs the list price after your discount.",
            ) : w("请先选择模型。", "Select a model first.")}
            on={allowWebSearch}
            disabled={busy || (!!reason && !allowWebSearch)}
            change={setSearch}
          />
          <DetailRows>
            <DetailDisclosure
              group={LISTING_ROWS}
              icon={Gauge}
              title={
                w("额度 ", "Limit ") +
                (terms ? limitText(w, terms) : "—") +
                " · " +
                w("并发 ", "Parallel ") +
                (terms ? (terms.parallelLimit ?? w("不限", "unlimited")) : "—")
              }
              hint={
                terms ? (
                  w("所有买家共用", "Shared by all buyers") +
                  (s.resetMs ? w(" · 上游重置 ", " · Upstream resets ") + date(s.resetMs) : "")
                ) : (
                  <span className="text-rose-800">
                    {w("额度或并发填写有误", "Check the limit and parallel requests")}
                  </span>
                )
              }
            >
              <TermFields s={s} draft={draft} set={set} />
            </DetailDisclosure>
            <EndRow s={s} end={draft.end} set={(end) => set({ ...draft, end })} />
            <ScheduleRow draft={schedule} group={LISTING_ROWS} />
          </DetailRows>
        </>
      )}
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}
