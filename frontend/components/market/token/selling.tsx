"use client";

import { apiIds, apiNames } from "./endpoints";
import {
  previewValueQuota,
  quotaConversionInput,
  quotaConversionNeeded,
  parseInitialValueUsage,
  valuePreviewBlocker,
} from "@/lib/share-value-quota";
import { VerificationBadge } from "@/components/common/market-verification";
import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { CalendarClock, ChevronDown, Clock3, Coins, Gauge, Hourglass, ReceiptText, Tag, Wallet } from "lucide-react";
import { ScheduleLine, ScheduleRow, scheduleText, useSchedule } from "./schedule-editor";
import type { ScheduleEdit, ScheduleFeed } from "./schedule";
import { endMs, endOf, inText, suggestionText, type End } from "./listing-end";
import { replaceCurrentSearch } from "@/lib/url-search";
import { MarketRefreshButton } from "@/components/dashboard/market-refresh-button";
import { DetailDisclosure, DetailRows } from "@/components/common/detail-rows";
import { SellingTabs } from "./orders";
import { QuotaMeter, RentalStat, StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import { ApiError, getShareUserLimitStatus } from "@/lib/api";
import {
  formatTokenMillions,
  millionsInputToTokens,
  tokensToMillionsInput,
  validTokenMillionsInput,
} from "@/lib/token-units";
import { formatUsdLimit, microsToUsdInput, parseUsdLimit } from "@/lib/share-value-quota";
import type { ShareTokenPeriod, ShareUserLimitStatusRow, ShareUserPolicy } from "@/lib/types";
import {
  api,
  date,
  Dialog,
  Empty,
  multiple,
  Provider,
  field,
  heading,
  modelName,
  More,
  money,
  money2,
  muted,
  requestText,
  providerName,
  sum,
  tab,
  Tariff,
  useAction,
  useData,
  useWords,
  type Api,
  type Catalog,
  type Ledger,
  type Summary,
  type Supply,
  type Words,
} from "./common";

type State = { tone: RentalTone; label: string; fix?: string };

/** What a Share is doing now and, if the seller can change that, how. */
export function supplyState(w: Words, reason: string): State {
  const states: Record<string, State> = {
    ready: { tone: "ok", label: w("接单中", "Selling") },
    schedule_waiting: { tone: "idle", label: w("等待时段", "Outside hours") },
    schedule_ended: {
      tone: "idle",
      label: w("时段已结束", "Window ended"),
      fix: w("请重新设置接单时段或下架。", "Choose new hours or unlist."),
    },
    schedule_unconfirmed: {
      tone: "warn",
      label: w("时段未确认", "Unconfirmed"),
      fix: w("新单已暂停，请核对并重新保存挂售设置。", "Orders paused. Review and save the listing again."),
    },
    schedule_identity: {
      tone: "warn",
      label: w("需确认时段", "Review hours"),
      fix: w("账号已变更，请重新选择时段。", "The account changed. Choose selling hours again."),
    },
    schedule_invalid: {
      tone: "warn",
      label: w("时段异常", "Invalid hours"),
      fix: w("无法读取原时段，已暂停接单。请重新设置。", "Unable to read hours. Orders paused until reset."),
    },
    clock_skew: {
      tone: "warn",
      label: w("时钟异常", "Clock skew"),
      fix: w("请联系管理员校准 Router 时间。", "Ask the administrator to sync the Router clock."),
    },
    busy: { tone: "info", label: w("并发已满", "Busy") },
    stopped: { tone: "warn", label: w("已停止接单", "Orders stopped") },
    syncing: { tone: "info", label: w("同步中", "Syncing") },
    eligible: { tone: "idle", label: w("未挂售", "Not listed") },
    listing_ended: {
      tone: "warn",
      label: w("挂售已失效", "Listing ended"),
      fix: w("上游绑定或授权有变动，请重新确认挂售。", "The upstream or grant changed. Confirm the listing again."),
    },
    cooldown: { tone: "warn", label: w("冷却中", "Cooling down") },
    paused: { tone: "idle", label: w("市场暂停", "Market paused") },
    health: { tone: "info", label: w("健康检查中", "Checking health") },
    offline: {
      tone: "danger",
      label: w("离线", "Offline"),
      fix: w("启动 Client 后自动恢复接单。", "Selling resumes once the Client is running."),
    },
    inactive: {
      tone: "idle",
      label: w("未启用", "Inactive"),
      fix: w("Share 已停用或到期，请先启用。", "Enable or renew the Share first."),
    },
    grant_expired: {
      tone: "warn",
      label: w("已自动下架", "Ended"),
      fix: w(
        "到了设定的下架时间，重新挂售即可继续接单。",
        "The listing reached its end time. List it again to resume.",
      ),
    },
    grant_limit: {
      tone: "warn",
      label: w("挂售额度用完", "Limit used up"),
      fix: w("提高额度，或等额度周期重置后自动恢复。", "Raise the limit, or wait for its window to reset."),
    },
    quota: { tone: "warn", label: w("账号额度用尽", "Account quota used up") },
    provider_unavailable: {
      tone: "danger",
      label: w("供应商不可用", "Provider unavailable"),
      fix: w("在 Client 中检查供应商账号。", "Check the provider account in the Client."),
    },
    model_denied: {
      tone: "danger",
      label: w("模型访问受限", "Model denied"),
      fix: w("上游账号无权使用此模型。", "The upstream account cannot use this model."),
    },
    reconfirm: {
      tone: "warn",
      label: w("需重新授权", "Consent needed"),
      fix: w("账号、设备或所有者已变更，确认后恢复接单。", "The account, device or owner changed. Confirm to resume."),
    },
    seller_identity: {
      tone: "danger",
      label: w("账号信息冲突", "Account conflict"),
      fix: w(
        "收款账号与此 Share 的所有者记录不一致，无法结算。请联系平台处理。",
        "The payout account does not match this Share's owner record, so orders cannot settle. Contact support.",
      ),
    },
    owner_missing: {
      tone: "danger",
      label: w("所有者未注册", "Owner not registered"),
      fix: w("请用 Share 所有者邮箱在本站注册并验证。", "Sign up here and verify the email that owns this Share."),
    },
    identity_conflict: {
      tone: "danger",
      label: w("上游账号重复", "Duplicate account"),
      fix: w("同一上游账号被多个 Share 使用，请只保留一个。", "Several Shares use one upstream account. Keep one."),
    },
    upgrade_required: {
      tone: "warn",
      label: w("请升级 Client", "Upgrade Client"),
      fix: w("升级到最新版 Client 后即可挂售。", "Install the latest Client to list this Share."),
    },
    rental: {
      tone: "idle",
      label: w("出租中", "Rented"),
      fix: w("整租、车位或 Client 租约结束并下架后可接单。", "Available after the rental ends and its listing closes."),
    },
    free_share: {
      tone: "idle",
      label: w("免费 Share", "Free Share"),
      fix: w("关闭公开免费后可接单。", "Turn off free access to sell."),
    },
    suspended: {
      tone: "danger",
      label: w("平台已暂停", "Suspended"),
      fix: w("请联系平台了解原因。", "Contact support for the reason."),
    },
    not_in_catalog: { tone: "idle", label: w("账号不支持", "Not supported") },
    no_token_receipt: {
      tone: "warn",
      label: w("缺少用量回执", "No token receipt"),
      fix: w(
        "上游不返回可核对的 Token 用量，暂时无法按量挂售。",
        "This upstream does not report the token usage needed for metered sales.",
      ),
    },
    market_waiting: {
      tone: "idle",
      label: w("无匹配商品", "No matching offer"),
      fix: w("请核对本站接收的供应商、API 和模型策略。", "Check the published supplier, API and model policies."),
    },
    catalog_required: {
      tone: "warn",
      label: w("缺少模型支持证据", "Model support unconfirmed"),
      fix: w(
        "请在 Client 确认该账号可用的模型，并刷新目录。",
        "Check the account’s models in the Client and refresh the catalog.",
      ),
    },
    binding_missing: {
      tone: "warn",
      label: w("未启用对应 API", "API disabled"),
      fix: w("请检查供应商和 Share 的 API 开关。", "Check both the provider and Share API switches."),
    },
    no_selected_offer: {
      tone: "warn",
      label: w("已暂停 · 无匹配商品", "Paused · No matching offer"),
      fix: w(
        "原范围暂不可售。可在挂售设置中选择其他商品。",
        "Your previous selection is unavailable. Choose another offer in listing settings.",
      ),
    },
    verification_required: {
      tone: "warn",
      label: w("待核验", "Not verified"),
      fix: w("自定义来源需由站长核验后才能接单。", "The site owner must verify custom sources before they sell."),
    },
    verification_expired: {
      tone: "warn",
      label: w("核验已到期", "Review expired"),
      fix: w("请联系站长重新核验。", "Ask the site owner to verify it again."),
    },
    verification_revoked: {
      tone: "warn",
      label: w("核验已撤销", "Review revoked"),
      fix: w("请联系站长了解原因。", "Ask the site owner for the reason."),
    },
    source_required: {
      tone: "warn",
      label: w("等待来源信息", "Awaiting source"),
      fix: w("请更新 Client 并同步 Share。", "Update the Client and sync the Share."),
    },
    source_mismatch: { tone: "warn", label: w("请核对上游绑定", "Check upstream binding") },
    model_mismatch: {
      tone: "idle",
      label: w("等待匹配模型", "No matching model"),
      fix: w(
        "检查固定模型或透传过滤器，挂售时选择匹配的商品。",
        "Check the fixed model or passthrough filter, then choose matching offers.",
      ),
    },
  };
  return states[reason] ?? { tone: "idle", label: reason };
}

/** Shows the best thing any of the Share's models is doing. */
const ORDER = ["ready", "busy", "syncing", "schedule_waiting", "eligible", "cooldown", "health", "paused"];
function lead(list: Supply[]) {
  const rank = (s: Supply) => {
    const at = ORDER.indexOf(s.reason);
    return at < 0 ? ORDER.length : at;
  };
  const first = [...list].sort((a, b) => Number(!!b.selected) - Number(!!a.selected) || rank(a) - rank(b))[0];
  const waiting = ["eligible", "market_waiting", "model_mismatch", "binding_missing", "verification_required"];
  if (first.authorized && !first.selected && waiting.includes(first.reason)) {
    const ended = first.schedule?.ended;
    if (ended) return { ...first, reason: ended.reason === "expired" ? "grant_expired" : "listing_ended" };
    if (first.schedule?.confirmed) return { ...first, reason: "no_selected_offer" };
  }
  return first;
}

function periodNames(w: Words): Record<ShareTokenPeriod, string> {
  return {
    lifetime: w("累计", "In total"),
    day: w("每天", "Per day"),
    week: w("每周", "Per week"),
    calendarMonth: w("每月", "Per month"),
    billingMonth: w("每个账期", "Per billing month"),
    sevenDays: w("每 7 天", "Every 7 days"),
    thirtyDays: w("每 30 天", "Every 30 days"),
    accountReset: w("随账号重置", "Account reset"),
  } as Record<ShareTokenPeriod, string>;
}

function limitText(w: Words, p?: ShareUserPolicy) {
  const amount = p?.valueQuota
    ? formatUsdLimit(p.valueQuota.limitUsdMicros)
    : p?.tokenLimit
      ? formatTokenMillions(p.tokenLimit) + " Token"
      : "";
  if (!amount) return w("不限", "Unlimited");
  const period = p?.tokenPeriod ?? "lifetime";
  return amount + (period === "lifetime" ? "" : " · " + periodNames(w)[period]);
}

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
    parallel: p ? String(p.parallelLimit ?? "") : "1",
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
            value={draft.parallel}
            placeholder={w("不限", "No limit")}
            onChange={(e) => set({ ...draft, parallel: e.target.value })}
          />
        </label>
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
const targetId = (r: Supply) => JSON.stringify([r.api, r.supplier, r.model]);
type Send = (
  s: Supply,
  remove: boolean,
  policy?: ShareUserPolicy,
  scheduleEdit?: ScheduleEdit,
  choices?: Selection[],
  draft?: Draft,
  revision?: number,
) => void;

/** Logo and name of a Share. The link opens its card. */
function ShareName({ s }: { s: Supply }) {
  const supplier = s.supplier ?? s.providerType;
  return (
    <h4 className="flex min-w-0 items-center gap-2 text-sm font-semibold text-slate-900">
      {supplier ? <Provider id={supplier} logoOnly /> : null}
      <a
        className="min-w-0 truncate rounded outline-none hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        title={s.subdomain}
        href={"/?focusKind=share&focusId=" + encodeURIComponent(s.shareId)}
      >
        {/* An unnamed Share reports its owner's email, which the seller knows. */}
        {s.name && !s.name.includes("@") ? s.name : s.subdomain}
      </a>
      <span className="contents max-sm:hidden">
        <VerificationBadge value={s.verification} />
      </span>
    </h4>
  );
}

/** The models in one line. The rest is counted; the details list them with their APIs. */
function ModelLine({ list }: { list: Supply[] }) {
  const w = useWords();
  const ids = [...new Set(list.flatMap((x) => (x.model ? [x.model] : [])))];
  if (!ids.length) return null;
  return (
    <span className="min-w-0 truncate" title={ids.map(modelName).join(" · ")}>
      {ids.slice(0, 2).map(modelName).join(" · ")}
      {ids.length > 2 ? w(` 等 ${ids.length} 个模型`, ` and ${ids.length - 2} more`) : ""}
    </span>
  );
}

function capacityLabel(w: Words, s: Supply) {
  const causes: Record<string, string> = {
    window_exhausted: w("上游额度已用完", "Upstream quota exhausted"),
    grant_busy: w("市场授权并发已满", "Market grant full"),
    share_busy: w("Share 并发已满", "Share full"),
    account_busy: w("账号池并发已满", "Account full"),
    model_throttled: w("上游模型暂时限流", "Model throttled"),
    client_busy: w("Client 资源不足", "Client at capacity"),
    grant_unavailable: w("授权额度同步中", "Checking grant quota"),
    grant_exhausted: w("授权额度耗尽", "Grant exhausted"),
    probing: w("正在试用恢复名额", "Recovery probe in progress"),
    binding_filtered: w("请检查供应商模型过滤设置", "Check the provider model filter"),
    supply_unreachable: w("Client 暂时无法连接", "Client unreachable"),
    model_capacity: w("上游模型繁忙", "Upstream model busy"),
    account_unavailable: w("上游账号暂不可用", "Upstream account unavailable"),
  };
  return s.capacityReason && causes[s.capacityReason];
}

/** Each model once, with its APIs. Offers in the same state share a chip. */
function Models({ list, main }: { list: Supply[]; main: string }) {
  const w = useWords();
  const chips = new Map<string, { model: string; apis: Api[]; note: string }>();
  for (const x of list) {
    if (!x.model) continue;
    const why = capacityLabel(w, x) || (x.reason !== main || x.cooldownUntil ? supplyState(w, x.reason).label : "");
    const until =
      x.cooldownUntil && list.length > 1 ? " · " + w("最早复查 ", "Check from ") + date(x.cooldownUntil) : "";
    const note = why ? why + until : "";
    const id = JSON.stringify([x.model, note]);
    const chip = chips.get(id) ?? { model: x.model, apis: [], note };
    if (x.api && !chip.apis.includes(x.api)) chip.apis.push(x.api);
    chips.set(id, chip);
  }
  if (!chips.size) return null;
  return (
    <ul className="flex min-w-0 flex-wrap gap-1">
      {[...chips].map(([id, { model, apis, note }]) => (
        <li
          key={id}
          title={model}
          className="max-w-full break-words rounded-md bg-slate-100 px-1.5 py-0.5 text-[11px] leading-4 text-slate-600"
        >
          <b className="font-semibold text-slate-900">{modelName(model)}</b>{" "}
          {apis.map((api) => apiNames[api]).join(" / ")}
          {note ? <span className="text-amber-800"> · {note}</span> : null}
        </li>
      ))}
    </ul>
  );
}

/** Three digits are enough to see what is left. */
const shortTokens = (n: number) => formatTokenMillions(Number(n.toPrecision(3)));

/** What this window has left to sell. Only Token limits report usage here. */
function useRemaining(s: Supply, email: string, version: number) {
  const [row, set] = React.useState<ShareUserLimitStatusRow>();
  const limit = s.policy?.valueQuota ? undefined : s.policy?.tokenLimit;
  React.useEffect(() => {
    if (!limit || !email) return;
    let live = true;
    getShareUserLimitStatus(s.shareId)
      .then((r) => live && set(r.rows.find((x) => x.email.toLowerCase() === email.toLowerCase())))
      // The limit itself is still shown.
      .catch(() => live && set(undefined));
    return () => {
      live = false;
    };
  }, [s.shareId, limit, email, version]);
  if (!limit || row?.tokensUsed == null) return undefined;
  const left = Math.max(0, limit - row.tokensUsed);
  const resetsAt = row.resetsAt ? Date.parse(row.resetsAt) : undefined;
  const end = Math.min(s.policy?.expiresAt ?? Infinity, resetsAt ?? Infinity) - Date.now();
  return {
    left,
    limit,
    percent: (100 * left) / limit,
    resetsAt,
    /** Quota that nobody can buy any more after a day. */
    expiring: left > 0 && end > 0 && end <= 86400000,
  };
}

/** Share, income today, quota, end, actions. A phone shows the first and last two. */
const COLUMNS =
  "lg:grid lg:grid-cols-[minmax(0,1.7fr)_7rem_minmax(0,1fr)_9rem_9rem_2.25rem] lg:items-center lg:gap-x-4";
const rowsBox = "divide-y divide-slate-200 overflow-hidden rounded-xl border bg-white ";

/** An earlier listing that has to be confirmed again, even when nothing is edited. */
const mustRenew = (s: Supply) =>
  s.authorized &&
  ((!!s.policy?.expiresAt && s.policy.expiresAt <= (s.serverNowMs ?? Date.now())) || s.schedule?.confirmed === false);
/** What this Share can sell now, at a price the seller has seen. */
const offersOf = (list: Supply[]) => list.filter((x) => x.eligible && x.api && x.model && x.supplier && x.quote);

function ListedRow({
  list,
  totals,
  email,
  version,
  busy,
  stuck,
  edit,
}: {
  list: Supply[];
  totals?: Summary[];
  email: string;
  version: number;
  busy: boolean;
  /** Waiting for the seller to do something. */
  stuck: boolean;
  edit: (s: Supply, remove: boolean) => void;
}) {
  const w = useWords();
  const [open, toggle] = React.useReducer((v) => !v, false);
  const id = React.useId();
  const s = lead(list);
  const state = supplyState(w, s.reason);
  const syncing = s.reason === "syncing" || !!s.stopped;
  const disputed = totals ? sum(totals, "disputedUnits") : 0n;
  const requests = totals?.reduce((n, t) => n + t.todayRequests, 0);
  const earned = totals && sum(totals, "todayUnits");
  const income = earned === undefined ? "—" : money2(earned);
  const quota = useRemaining(s, email, version);
  const now = s.serverNowMs ?? Date.now();
  const ends = s.policy?.expiresAt;
  const plan = s.schedule?.plan;
  // With nothing to sell, only a confirmed listing can still change its limits or hours.
  const settable = offersOf(list).length > 0 || (!!s.schedule?.confirmed && s.authorized && !s.needsConsent);
  // Offers the seller left out are no problem of this listing.
  const chosen = list.filter((x) => x.selected);
  const hint = s.stopped
    ? s.syncState === "changed"
      ? w(
          "授权已变化，仍暂停接单。请确认要移除当前授权。",
          "Grant changed. Orders remain stopped. Confirm removal of this grant.",
        )
      : s.syncState === "failed"
        ? w("移除授权失败，系统将继续重试。", "Removal failed. Retrying automatically.")
        : w("已停止新单，正在同步移除授权。", "New orders stopped. Removing the grant.")
    : s.cooldownUntil && list.length === 1
      ? w("最早重新检查 ", "Next check from ") + date(s.cooldownUntil)
      : state.fix;
  const endText = !ends
    ? w("不自动下架", "Stays listed")
    : ends <= now
      ? w("已到时间", "Ended")
      : inText(w, ends - now) + w("下架", "");
  return (
    <li className="min-w-0 px-4 py-3">
      <div className={"relative min-w-0 max-lg:pr-11 " + COLUMNS}>
        <div className="grid min-w-0 gap-1">
          <div className="flex min-w-0 items-center gap-2 max-lg:justify-between">
            <ShareName s={s} />
            <StatusChip tone={state.tone}>{state.label}</StatusChip>
          </div>
          <p className={"flex min-w-0 items-center gap-1.5 max-lg:hidden " + muted}>
            {chosen.length ? <ModelLine list={chosen} /> : null}
            {plan && plan.mode !== "always" ? (
              <span className="flex shrink-0 items-center gap-1">
                <Clock3 aria-hidden className="size-3.5" />
                {scheduleText(w, plan)}
              </span>
            ) : null}
          </p>
          <p className={"flex min-w-0 flex-wrap gap-x-2 tabular-nums lg:hidden " + muted}>
            <span>
              {w("今日", "Today")} <b className="font-semibold text-slate-900">{income}</b>
            </span>
            {quota ? (
              <span>
                {w("剩余", "Left")} {Math.round(quota.percent)}%
              </span>
            ) : null}
            <span>{endText}</span>
          </p>
        </div>
        <div className="grid min-w-0 max-lg:hidden">
          <span
            title={earned === undefined ? undefined : money(earned)}
            className="text-sm font-semibold tabular-nums text-slate-900"
          >
            {income}
          </span>
          {disputed > 0n ? (
            <span className="truncate text-xs leading-5 tabular-nums text-amber-800">
              {w("冻结 ", "Held ") + money(disputed)}
            </span>
          ) : (
            <span className={"tabular-nums " + muted}>{requests === undefined ? "—" : requestText(w, requests)}</span>
          )}
        </div>
        <div className="grid min-w-0 gap-1.5 text-xs tabular-nums max-lg:hidden">
          {quota ? (
            <>
              <span className="flex items-baseline justify-between gap-2 text-slate-600">
                <span>
                  {w("剩余 ", "Left ")}
                  <b className="font-semibold text-slate-900">{shortTokens(quota.left)}</b>
                </span>
                <span className="truncate">/ {shortTokens(quota.limit)}</span>
              </span>
              <QuotaMeter
                label={w("剩余额度", "Quota left")}
                percent={quota.percent}
                parts={[
                  {
                    percent: quota.percent,
                    tone: quota.percent <= 10 ? "danger" : quota.percent <= 30 ? "warn" : "ok",
                  },
                ]}
              />
            </>
          ) : (
            <span className="text-slate-700">{limitText(w, s.policy)}</span>
          )}
        </div>
        <div className="grid min-w-0 text-xs leading-5 tabular-nums max-lg:hidden">
          <span className={ends && ends <= now ? "text-amber-800" : "text-slate-900"}>{endText}</span>
          {ends ? <span className="truncate text-slate-600">{date(ends)}</span> : null}
        </div>
        {hint ? (
          <p className="text-xs leading-5 text-amber-800 max-lg:mt-1 lg:order-last lg:col-span-full lg:mt-1">{hint}</p>
        ) : null}
        <div
          className={
            "flex items-center justify-end max-lg:-mr-11 max-lg:mt-2 max-lg:empty:hidden" +
            (stuck || open ? "" : " max-lg:hidden")
          }
        >
          {settable ? (
            <Button
              className="h-9 max-lg:flex-1"
              size="sm"
              variant={stuck || s.needsConsent ? "primary" : "outline"}
              isDisabled={busy || syncing}
              onPress={() => edit(s, false)}
            >
              {s.needsConsent
                ? w("重新授权", "Confirm again")
                : s.reason === "schedule_ended"
                  ? w("重新设置", "Reschedule")
                  : mustRenew(s) || ["grant_expired", "listing_ended", "reconfirm"].includes(s.reason)
                    ? w("重新挂售", "List again")
                    : w("挂售设置", "Listing settings")}
            </Button>
          ) : null}
          {s.stopped && (s.syncState === "failed" || s.syncState === "changed") ? (
            <Button
              className="h-9 max-lg:flex-1"
              size="sm"
              variant="outline"
              isDisabled={busy}
              onPress={() => edit(s, true)}
            >
              {w("重试移除", "Retry removal")}
            </Button>
          ) : null}
        </div>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={id}
          aria-label={w("挂售详情", "Listing details") + " " + s.subdomain}
          onClick={toggle}
          className="grid size-9 place-items-center rounded-lg text-slate-500 outline-none transition-colors hover:bg-slate-100 hover:text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring max-lg:absolute max-lg:-right-2 max-lg:top-0"
        >
          <ChevronDown
            aria-hidden
            className={"size-4 transition-transform motion-reduce:transition-none" + (open ? " rotate-180" : "")}
          />
        </button>
      </div>
      {open ? (
        <ListingDetails id={id} s={s} list={chosen} totals={totals} disputed={disputed} quota={quota}>
          {s.stopped ? null : (
            <div className="flex min-w-0 items-center justify-between gap-3 border-t border-slate-200 pt-3">
              <p className={muted}>
                {w("停止接新单，进行中的请求照常完成", "Stops new orders. Running requests still finish.")}
              </p>
              <Button
                className="h-9 shrink-0 text-rose-700"
                size="sm"
                variant="outline"
                isDisabled={busy}
                onPress={() => edit(s, true)}
              >
                {s.authorized ? w("下架", "Unlist") : w("取消挂售", "Cancel listing")}
              </Button>
            </div>
          )}
        </ListingDetails>
      ) : null}
    </li>
  );
}

function ListingDetails({
  id,
  s,
  list,
  totals,
  disputed,
  quota,
  children,
}: {
  id: string;
  s: Supply;
  list: Supply[];
  totals?: Summary[];
  disputed: bigint;
  quota: ReturnType<typeof useRemaining>;
  children: React.ReactNode;
}) {
  const w = useWords();
  const rows: [string, React.ReactNode, boolean?][] = [
    [w("待到账", "Pending"), totals ? money(sum(totals, "pendingUnits")) : "—"],
    [w("额度", "Limit"), limitText(w, s.policy)],
    [w("并发", "Parallel"), s.policy?.parallelLimit ?? w("不限", "No limit")],
    [w("自动下架", "Ends"), s.policy?.expiresAt ? date(s.policy.expiresAt) : w("不自动", "Never")],
    ...(quota?.resetsAt ? [[w("额度重置", "Limit resets"), date(quota.resetsAt)] as [string, string]] : []),
    ...(s.resetMs ? [[w("上游额度重置", "Upstream resets"), date(s.resetMs)] as [string, string]] : []),
    ...(disputed > 0n ? [[w("争议冻结", "On hold"), money(disputed), true] as [string, string, boolean]] : []),
  ];
  return (
    <div id={id} className="mt-3 grid min-w-0 gap-3 rounded-lg bg-slate-50 p-3">
      <span className="empty:hidden sm:hidden">
        <VerificationBadge value={s.verification} />
      </span>
      <Models list={list} main={s.reason} />
      {!s.stopped && <ScheduleLine value={s.schedule} listed />}
      {s.reason === "schedule_waiting" && (
        <p className={muted}>{w("到时请保持 Client 在线。", "Keep the Client online during selling hours.")}</p>
      )}
      <dl className="grid min-w-0 grid-cols-2 gap-x-4 gap-y-2 text-xs sm:grid-cols-3 lg:grid-cols-6">
        {rows.map(([label, value, warn]) => (
          <div key={label} className="min-w-0">
            <dt className={warn ? "text-amber-800" : "text-slate-600"}>{label}</dt>
            <dd className={"font-medium tabular-nums " + (warn ? "text-amber-800" : "text-slate-900")}>{value}</dd>
          </div>
        ))}
      </dl>
      {quota?.expiring ? (
        <p className="text-xs leading-5 text-amber-800">
          {w(
            "24 小时内将下架或重置额度，仍有额度没卖完。",
            "The listing ends or its quota resets within 24 hours, with quota unsold.",
          )}
        </p>
      ) : null}
      {children}
    </div>
  );
}

function EligibleRow({ list, busy, edit }: { list: Supply[]; busy: boolean; edit: (s: Supply) => void }) {
  const w = useWords();
  const s = list.find((x) => x.available) ?? list[0];
  return (
    <li className="flex min-w-0 items-center gap-3 px-4 py-3">
      <div className="grid min-w-0 flex-1 gap-1">
        <ShareName s={s} />
        <p className={"flex min-w-0 " + muted}>
          <ModelLine list={list.filter((x) => x.available)} />
        </p>
      </div>
      <Button
        className="h-9 shrink-0"
        size="sm"
        variant="primary"
        isDisabled={busy || !s.schedule}
        onPress={() => edit(s)}
      >
        {w("设置并挂售", "Review and list")}
      </Button>
    </li>
  );
}

function Section({
  id,
  title,
  count,
  tone = "slate",
  first,
  children,
}: {
  id: string;
  title: string;
  count: number;
  tone?: "slate" | "amber";
  first: boolean;
  children: React.ReactNode;
}) {
  const amber = tone === "amber";
  return (
    <section aria-labelledby={id} className={"grid gap-2 " + (first ? "" : "border-t border-slate-200 pt-5")}>
      <div className="flex min-h-9 flex-wrap items-center gap-2">
        <h3 id={id} className={amber ? heading.replace("text-slate-500", "text-amber-700") : heading}>
          {title}
          {count ? (
            <span className={"ml-1.5 tabular-nums " + (amber ? "text-amber-600" : "text-slate-400")}>{count}</span>
          ) : null}
        </h3>
      </div>
      {children}
    </section>
  );
}

export function Selling({
  catalog,
  version,
  refresh,
  openEarnings,
}: {
  catalog: Catalog;
  version: number;
  refresh: () => void;
  openEarnings: () => void;
}) {
  const w = useWords();
  const [tick, reload] = React.useReducer((n) => n + 1, 0);
  const supply = useData<ScheduleFeed & { items: Supply[]; revision: number }>("me/supply", version + tick, 15000);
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
  const earnings = useData<Ledger>("me/earnings?summaryOnly=true", version, 30000);
  const [selected, select] = React.useState<{ s: Supply; remove: boolean }>();
  const pendingId = React.useRef<{ request: string; id: string } | null>(null);
  const submit = useAction();
  const groups = new Map<string, Supply[]>();
  for (const row of feed?.items ?? []) {
    const s = {
      ...row,
      serverNowMs: feed?.serverNowMs,
      schedule: feed?.scheduleVersion === 1 ? feed.schedules?.[row.shareId] : undefined,
    };
    if (
      !s.authorized &&
      !s.stopped &&
      s.available &&
      s.syncState !== "removed" &&
      s.schedule?.problem === "schedule_unconfirmed"
    )
      s.reason = "schedule_unconfirmed";
    groups.set(s.shareId, [...(groups.get(s.shareId) ?? []), s]);
  }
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
  const isListed = (list: Supply[]) =>
    list.some((x) => x.stopped || x.authorized || x.reason === "syncing" || x.reason === "schedule_unconfirmed");
  const mine = all.filter(isListed);
  const stuck = mine.filter((g) => {
    const s = lead(g);
    return s.reason !== "model_mismatch" && !!supplyState(w, s.reason).fix;
  });
  const healthy = mine.filter((g) => !stuck.includes(g));
  const rest = all.filter((g) => !isListed(g));
  const eligible = rest.filter((g) => g.some((x) => x.available));
  const blocked = rest.filter((g) => !eligible.includes(g));
  const totals = earnings.data?.summary;
  const today = totals?.reduce((n, t) => n + t.todayRequests, 0);
  // What this seller can sell, at the price of the supplier behind it.
  const sold = all.flat().filter((s) => s.reason !== "model_mismatch" && (s.authorized || s.available));
  const priced = catalog.models.filter(
    (m) => m.price && sold.some((s) => s.model === m.model && s.providerType === m.supplier),
  );
  const net = (priced.length ? priced : catalog.models)
    .map((m) => (m.coefficientPpm * (10000 - catalog.commissionBps)) / 10000)
    .sort((a, b) => a - b);
  const range = [...new Set([net[0], net[net.length - 1]])];
  const send: Send = (s, remove, policy, scheduleEdit, choices, draft, revision) =>
    submit.run(async () => {
      if (!remove && !catalog.email) throw Error(w("请先刷新市场报价。", "Refresh the catalog first."));
      if (!remove && (!s.schedule || (!policy && !scheduleEdit)))
        throw Error(w("请刷新后核对时段。", "Refresh to verify hours."));
      const scheduleOnly = !remove && !policy && !!scheduleEdit;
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
        "me/supply/" + encodeURIComponent(s.shareId) + (scheduleOnly ? "/schedule" : ""),
        remove ? "DELETE" : "PUT",
        {
          configRevision: s.configRevision,
          grantRevision: s.grantRevision,
          operationId: pendingId.current.id,
          ...(policy
            ? { revision, ...(choices ? { selected: choices } : { preserveScope: true }), conversion, initialization }
            : {}),
          policy,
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
  const listedRows = (rows: Supply[][], stuck: boolean) => (
    <div className="grid min-w-0 gap-1.5">
      <div aria-hidden className={"hidden px-4 text-xs text-slate-500 " + COLUMNS}>
        <span>Share</span>
        <span>{w("今日净收益", "Net today")}</span>
        <span>{w("剩余额度", "Quota left")}</span>
        <span>{w("自动下架", "Ends")}</span>
      </div>
      <ul className={rowsBox + (stuck ? "border-amber-300" : "border-slate-300")}>
        {rows.map((list) => (
          <ListedRow
            key={list[0].shareId}
            list={list}
            totals={totals?.filter((x) => x.shareId === list[0].shareId)}
            email={catalog.email}
            version={version}
            busy={submit.busy}
            stuck={stuck}
            edit={(s, remove) => {
              submit.clear();
              select({ s, remove });
            }}
          />
        ))}
      </ul>
    </div>
  );
  const error = supply.error || earnings.error || (!selected && submit.error);
  return (
    <div className="grid min-w-0 gap-5">
      {notice ? <Alert status="accent">{notice}</Alert> : null}
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <SellingTabs earnings={false} choose={(earnings) => earnings && openEarnings()} />
        <span className={"ml-auto " + muted}>{w("按 UTC 日期统计", "Days in UTC")}</span>
        <MarketRefreshButton busy={supply.loading || earnings.loading} onRefresh={refresh} />
      </div>
      <dl className="grid min-w-0 grid-cols-2 gap-2 lg:grid-cols-4">
        <RentalStat
          icon={Tag}
          label={w("到手价", "You receive")}
          value={net.length ? range.map(multiple).join("–") + "×" : "—"}
          unit={w("官方价", "list price")}
          hint={
            catalog.email
              ? w("已扣服务费", "After the fee of") + " " + catalog.commissionBps / 100 + "%"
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
        <RentalStat
          icon={Hourglass}
          label={w("待到账", "Pending")}
          value={totals ? money2(sum(totals, "pendingUnits")) : "—"}
          exact={totals && money(sum(totals, "pendingUnits"))}
          hint={w("成交 7 天后入钱包", "Paid after 7 days")}
        />
      </dl>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {feed && feed.scheduleVersion !== 1 && (
        <Alert status="warning">
          {w(
            "请升级 Router 并刷新页面，确认接单时段后再挂售。",
            "Upgrade the Router and refresh to verify selling hours.",
          )}
        </Alert>
      )}
      {stuck.length ? (
        <Section id="tm-stuck" title={w("需要处理", "Needs attention")} count={stuck.length} tone="amber" first>
          {listedRows(stuck, true)}
        </Section>
      ) : null}
      {healthy.length ? (
        <Section id="tm-listed" title={w("挂售中", "Listed")} count={healthy.length} first={!stuck.length}>
          {listedRows(healthy, false)}
        </Section>
      ) : null}
      <Section id="tm-eligible" title={w("可挂售", "Ready to list")} count={eligible.length} first={!mine.length}>
        {eligible.length ? (
          <>
            <p className={muted}>
              {w("挂售前请确认上游账号允许转售。", "Make sure the upstream account permits resale before listing.")}
            </p>
            <ul className={rowsBox + "border-slate-300"}>
              {eligible.map((list) => (
                <EligibleRow
                  key={list[0].shareId}
                  edit={(s) => {
                    submit.clear();
                    select({ s, remove: false });
                  }}
                  list={list}
                  busy={submit.busy || !catalog.email}
                />
              ))}
            </ul>
          </>
        ) : supply.data && mine.length ? (
          <p className={muted}>
            {w(
              "没有更多可挂售的 Share。需要在线、健康、未出租、未公开免费，且账号类型被市场接受。",
              "No other Shares to list. A Share must be online, healthy, not rented or free, and of an accepted account type.",
            )}
          </p>
        ) : supply.data ? (
          <Empty>
            {w("还没有可挂售的 Share", "No Shares to list yet")}
            <p className="mt-1 text-xs text-slate-500">
              {w(
                "需要在线、健康、未出租、未公开免费，且账号类型被市场接受。",
                "A Share must be online, healthy, not rented or free, and of an accepted account type.",
              )}
            </p>
          </Empty>
        ) : null}
      </Section>
      {blocked.length ? (
        <Section id="tm-blocked" title={w("暂不可挂售", "Not available")} count={blocked.length} first={false}>
          <ul className={rowsBox + "border-slate-300"}>
            {blocked.map((list) => {
              const s = lead(list);
              const state = supplyState(w, s.reason);
              return (
                <li key={s.shareId} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3">
                  <ShareName s={s} />
                  <StatusChip tone={state.tone}>{state.label}</StatusChip>
                  {state.fix ? (
                    <span className="min-w-0 basis-full text-xs text-slate-600 sm:basis-auto">{state.fix}</span>
                  ) : null}
                </li>
              );
            })}
          </ul>
        </Section>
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
                "只转发文本、图片和买家自己执行的工具，不会用你的账号联网搜索或生成图片。",
                "Only text, images and tools the buyer runs are forwarded. Your account never searches the web or creates images.",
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
  const [chosen, choose] = React.useState(initial);
  const [follow, setFollow] = React.useState(() => offers.filter((r) => r.follow).map((r) => r.api));
  const choices = offers
    .filter((r) => chosen.includes(targetId(r)))
    .map(({ api, supplier, model, quote }) => ({ api, supplier, model, quote, follow: follow.includes(api) }));
  const changed = offers.some(
    (r) => initial.includes(targetId(r)) !== chosen.includes(targetId(r)) || !!r.follow !== follow.includes(r.api),
  );
  const preserve = !!s.schedule?.confirmed && s.authorized && !s.needsConsent && !changed;
  const omitted =
    s.schedule?.listedScope?.filter(
      (t) => !offers.some((r) => r.selected && t.api === r.api && t.model === r.model && t.supplier === r.supplier),
    ) ?? [];
  const combined = !s.authorized || !!s.needsConsent || renew || different || changed;
  const disabled =
    (combined && ((!choices.length && !preserve) || !policy)) ||
    !schedule.valid ||
    (!combined && !schedule.changed) ||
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
      dirty={!remove && (different || changed || confirmed || schedule.changed)}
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
            const rows = offers.filter((x) => x.api === api);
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
                        className={tab(picked) + " max-w-full"}
                        onClick={() => {
                          choose(picked ? chosen.filter((x) => x !== id) : [...chosen, id]);
                          if (picked && on === 1) setFollow(follow.filter((x) => x !== api));
                        }}
                      >
                        <Provider id={row.supplier!} logoOnly />
                        <span className="min-w-0 truncate">{modelName(row.model!)}</span>
                        <span className={"tabular-nums " + (picked ? "text-sky-700" : "text-slate-500")}>
                          × {multiple(((row.coefficientPpm ?? 0) * (10000 - fee)) / 10000)}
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
          {offers.length ? (
            <p className={"-mt-2 " + muted}>
              {w(
                "× 后为到手价，按官方价倍数，已扣服务费。",
                "× is what you receive, as a multiple of list price after the fee.",
              )}
            </p>
          ) : null}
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
