"use client";
/* The Shares of a seller in the routing table: what each sells and earns, and
 * the buttons to list, adjust or unlist it. */
import * as React from "react";
import { Button } from "@heroui/react";
import { ChevronDown, Clock3 } from "lucide-react";
import { VerificationBadge } from "@/components/common/market-verification";
import { StatusChip } from "@/components/dashboard/share-market/rental-ui";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { getShareUserLimitStatus } from "@/lib/api";
import { formatUsdLimit } from "@/lib/share-value-quota";
import { formatTokenMillions } from "@/lib/token-units";
import type { ShareTokenPeriod, ShareUserLimitStatusRow, ShareUserPolicy } from "@/lib/types";
import {
  date,
  modelName,
  money,
  money2,
  muted,
  Provider,
  TrialGiven,
  requestText,
  sum,
  useWords,
  type Api,
  type Summary,
  type Supply,
  type Words,
} from "./common";
import { apiList, apiNames } from "./endpoints";
import { inText } from "./listing-end";
import { cardClass, focusRing } from "./route-table";
import { ScheduleLine, scheduleText } from "./schedule-editor";
import { reviewable, SourceReview } from "./source-review";
import { firstToken, seconds } from "./speed";
import { availableText, demandDetail, extraApiOffers, lead, listingChanges, listingHint, offersOf, offerText, rentedClientText, supplyState, targetId } from "./supply-state";
import { cn } from "@/lib/utils";

export function periodNames(w: Words): Record<ShareTokenPeriod, string> {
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

export function limitText(w: Words, p?: ShareUserPolicy) {
  const amount = p?.valueQuota
    ? formatUsdLimit(p.valueQuota.limitUsdMicros)
    : p?.tokenLimit
      ? formatTokenMillions(p.tokenLimit) + " Token"
      : "";
  if (!amount) return w("不限", "Unlimited");
  const period = p?.tokenPeriod ?? "lifetime";
  return amount + (period === "lifetime" ? "" : " · " + periodNames(w)[period]);
}

/** Logo and name of a Share. The link opens its card. */
export function ShareName({ s, mark = true }: { s: Supply; mark?: boolean }) {
  const w = useWords();
  const supplier = s.supplier ?? s.providerType;
  return (
    <h4 className="flex min-w-0 flex-wrap items-center gap-x-2 text-sm font-semibold text-slate-900">
      {supplier ? <Provider id={supplier} logoOnly /> : null}
      <a
        className="min-w-0 truncate rounded outline-none hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        title={s.subdomain}
        href={"/?focusKind=share&focusId=" + encodeURIComponent(s.shareId)}
      >
        {/* An unnamed Share reports its owner's email, which the seller knows. */}
        {s.name && !s.name.includes("@") ? s.name : s.subdomain}
      </a>
      {mark ? (
        <span className="contents max-sm:hidden">
          <VerificationBadge value={s.verification} />
        </span>
      ) : null}
      {s.rentedClient && (
        <span className="min-w-0 basis-full text-xs font-normal leading-5 text-slate-600 [overflow-wrap:anywhere]">
          {s.rentedClient.name} · {rentedClientText(w, s.rentedClient)}
        </span>
      )}
    </h4>
  );
}

/** The models in one line. The rest is counted; the details list them with their APIs. */
export function ModelLine({ list }: { list: Supply[] }) {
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
    upstream_limited: w("上游限流", "Rate limited"),
    limit_recheck: w("限流刚结束，复查中", "Limit over, checking"),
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
    account_refused: w("上游拒绝了这个账号", "Upstream refused the account"),
    account_unavailable: w("上游账号暂不可用", "Upstream account unavailable"),
  };
  return s.capacityReason && causes[s.capacityReason];
}

/** The upstream names the end of its own limit. Any other pause ends with a try. */
const backText = (w: Words, reason: string, until: number) =>
  reason === "quota"
    ? w(`预计 ${date(until)} 恢复`, `Back around ${date(until)}`)
    : w("最早重新检查 ", "Next check from ") + date(until);

/** Only combine APIs with the same state and observed speed. */
function Models({ list, main }: { list: Supply[]; main: string }) {
  const w = useWords();
  const { t } = useLocaleText();
  const chips = new Map<string, { model: string; apis: Api[]; note: string; speed: string }>();
  for (const x of list) {
    if (!x.model) continue;
    const why = capacityLabel(w, x) || (x.reason !== main || x.cooldownUntil ? supplyState(w, x.reason, x).label : "");
    const until =
      x.cooldownUntil && list.length > 1 ? " · " + backText(w, x.reason, x.cooldownUntil) : "";
    const note = why ? why + until : "";
    let speed = x.speed ? firstToken(t, x.speed.firstMsP50) : "";
    if (x.speed?.sourceFirstMsP50 != null) {
      speed += w("，", ", ") + t("market.token.source", { time: seconds(t, x.speed.sourceFirstMsP50) });
    }
    const id = JSON.stringify([x.model, note, speed]);
    const chip = chips.get(id) ?? { model: x.model, apis: [], note, speed };
    if (x.api && !chip.apis.includes(x.api)) chip.apis.push(x.api);
    chips.set(id, chip);
  }
  if (!chips.size) return null;
  return (
    <ul className="flex min-w-0 flex-wrap gap-1">
      {[...chips].map(([id, { model, apis, note, speed }]) => (
        <li
          key={id}
          title={model}
          className="max-w-full break-words rounded-md bg-slate-100 px-1.5 py-0.5 text-[11px] leading-4 text-slate-600"
        >
          <b className="font-semibold text-slate-900">{modelName(model)}</b>{" "}
          {apis.map((api) => apiNames[api]).join(" / ")}
          {note ? <span className="text-amber-800"> · {note}</span> : null}
          {speed && <span className="block tabular-nums text-slate-700">{speed}</span>}
        </li>
      ))}
    </ul>
  );
}

/** Three digits are enough to see what is left. */
const shortTokens = (n: number) => formatTokenMillions(Number(n.toPrecision(3)));

/** What this window has left to sell. Only Token limits report usage here. */
export function useRemaining(s: Supply, email: string, version: number) {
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

/** An earlier listing that has to be confirmed again, even when nothing is edited. */
export const mustRenew = (s: Supply) =>
  s.authorized &&
  ((!!s.policy?.expiresAt && s.policy.expiresAt <= (s.serverNowMs ?? Date.now())) || s.schedule?.confirmed === false);

export function UsageEvidence({ s }: { s: Supply }) {
  const w = useWords();
  const usage = s.usageRejected;
  if (s.reason !== "usage_rejected" || !usage) return null;
  return (
    <span className="block break-words tabular-nums">
      {date(usage.atMs)} · {usage.model} · {w("上报输出", "Reported output")} {BigInt(usage.output).toLocaleString()} · {w("该单上限", "Order limit")} {BigInt(usage.outputCap).toLocaleString()} tokens
    </span>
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
  const demand = demandDetail(w, s);
  if (demand) rows.push(demand);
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
            <dd className={"font-medium tabular-nums [overflow-wrap:anywhere] " + (warn ? "text-amber-800" : "text-slate-900")}>{value}</dd>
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

export type SellerContext = {
  fee: number;
  totals?: Summary[];
  email: string;
  version: number;
  busy: boolean;
  /** Listing needs a price list. */
  canList: boolean;
  suggestions: string[];
  reload: () => void;
  /** Extra offer IDs to preselect in listing settings. */
  edit: (s: Supply, remove: boolean, add?: string[]) => void;
};

/** What the listing earns and until when it sells, with its settings. The second
 * half of a listed Share in the table. */
export function ListingBar({
  list,
  model,
  stuck,
  seller,
}: {
  list: Supply[];
  /** The model of the table this is in. Without one it covers the whole Share. */
  model?: string;
  /** Waiting for the seller to do something. */
  stuck: boolean;
  seller: SellerContext;
}) {
  const w = useWords();
  const [open, toggle] = React.useReducer((v) => !v, false);
  const id = React.useId();
  const { fee, email, version, busy, suggestions, reload, edit } = seller;
  const rows = model ? list.filter((x) => x.model === model) : [];
  const s = lead(rows.length ? rows : list);
  const totals = seller.totals?.filter((x) => x.shareId === s.shareId);
  const here = totals?.filter((x) => !model || x.model === model);
  const state = supplyState(w, s.reason, s);
  const syncing = s.reason === "syncing" || !!s.stopped;
  const disputed = here ? sum(here, "disputedUnits") : 0n;
  const earned = here && sum(here, "todayUnits");
  const requests = here?.reduce((n, t) => n + t.todayRequests, 0);
  const quota = useRemaining(s, email, version);
  const now = s.serverNowMs ?? Date.now();
  const ends = s.policy?.expiresAt;
  const plan = s.schedule?.plan;
  // With nothing to sell, only a confirmed listing can still change its limits or hours.
  const settable = offersOf(list).length > 0 || (!!s.schedule?.confirmed && s.authorized && !s.needsConsent);
  // Offers the seller left out are no problem of this listing.
  const chosen = list.filter((x) => x.selected);
  const resting = ["cooldown", "quota"].includes(s.reason) && !!s.cooldownUntil;
  const fix = s.stopped
    ? s.syncState === "changed"
      ? w(
          "授权已变化，仍暂停接单。请确认要移除当前授权。",
          "Grant changed. Orders remain stopped. Confirm removal of this grant.",
        )
      : s.syncState === "failed"
        ? w("移除授权失败，系统将继续重试。", "Removal failed. Retrying automatically.")
        : w("已停止新单，正在同步移除授权。", "New orders stopped. Removing the grant.")
    : resting
      ? // The row above already tells when a model is back.
        model
        ? undefined
        : backText(w, s.reason, s.cooldownUntil!)
      : state.fix;
  const changes = listingChanges(w, s, fee, !!model);
  const extra = model && !stuck && !syncing && !fix && !changes.length && !mustRenew(s) && !reviewable(w, s)
    ? extraApiOffers(rows)
    : [];
  const hint = extra.length ? undefined : listingHint(w, s, list, fix, settable && !mustRenew(s));
  const low = quota && (quota.percent <= 10 ? "text-rose-700" : quota.percent <= 30 ? "text-amber-800" : "");
  return (
    <div className="grid min-w-0 gap-1.5 border-t border-slate-200 px-3 py-2 text-xs leading-5 text-slate-600">
      <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1">
        <span className="tabular-nums" title={earned === undefined ? undefined : money(earned)}>
          {w("今日净收益 ", "Net today ")}
          <b className="font-semibold text-slate-900">{earned === undefined ? "—" : money2(earned)}</b>
          {requests ? " · " + requestText(w, requests) : ""}
        </span>
        <TrialGiven units={s.schedule?.trialTodayUnits} />
        {disputed > 0n ? (
          <span className="tabular-nums text-amber-800">{w("冻结 ", "Held ") + money(disputed)}</span>
        ) : null}
        <span className={cn("tabular-nums", low)}>
          {quota ? (
            <>
              {w("剩余额度 ", "Quota left ")}
              <b className={cn("font-semibold", low || "text-slate-900")}>{shortTokens(quota.left)}</b> /{" "}
              {shortTokens(quota.limit)}
            </>
          ) : (
            w("额度 ", "Limit ") + limitText(w, s.policy)
          )}
        </span>
        <span className={cn("tabular-nums", ends && ends <= now && "text-amber-800")} title={ends ? date(ends) : undefined}>
          {!ends
            ? w("不自动下架", "Stays listed")
            : ends <= now
              ? w("已到时间", "Ended")
              : inText(w, ends - now) + w("下架", "")}
        </span>
        {plan && plan.mode !== "always" ? (
          <span className="flex min-w-0 items-center gap-1">
            <Clock3 aria-hidden className="size-3.5 shrink-0" />
            {scheduleText(w, plan)}
          </span>
        ) : null}
        <span className="ml-auto flex items-center gap-1">
          {settable ? (
            <Button
              className="h-9"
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
            <Button className="h-9" size="sm" variant="outline" isDisabled={busy} onPress={() => edit(s, true)}>
              {w("重试移除", "Retry removal")}
            </Button>
          ) : null}
          <button
            type="button"
            aria-expanded={open}
            aria-controls={id}
            aria-label={w("挂售详情", "Listing details") + " " + s.subdomain}
            onClick={toggle}
            className={cn(
              "grid size-9 place-items-center rounded-lg text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-900 pointer-coarse:size-11",
              focusRing,
            )}
          >
            <ChevronDown
              aria-hidden
              className={cn("size-4 transition-transform motion-reduce:transition-none", open && "rotate-180")}
            />
          </button>
        </span>
      </div>
      {changes.map((text) => (
        <p key={text} className="min-w-0 tabular-nums text-slate-700 [overflow-wrap:anywhere]">
          {text}
        </p>
      ))}
      {extra.length > 0 && (
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-slate-700">
          <span className="min-w-0 [overflow-wrap:anywhere]">
            {w("还能接 ", "You can also take ")}{apiList(extra.map((r) => r.api!), w)}{w(" 的单", " orders")}
          </span>
          <Button
            size="sm"
            className={cn("h-9 shrink-0", focusRing)}
            variant="outline"
            isDisabled={busy}
            onPress={() => edit(s, false, extra.map(targetId))}
          >
            {w("一起接", "Add APIs")}
          </Button>
        </div>
      )}
      {hint ? (
        <div className={cn("min-w-0 [overflow-wrap:anywhere]", stuck && "text-amber-800")}>
          {hint.text}
          {hint.link && (
            <a
              href={hint.link.href}
              className="rounded text-sky-800 underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            >
              {hint.link.label}
            </a>
          )}
          {hint.after}
          {fix && <UsageEvidence s={s} />}
        </div>
      ) : null}
      <SourceReview s={s} suggestions={suggestions} done={reload} />
      {open ? (
        <ListingDetails
          id={id}
          s={s}
          list={chosen}
          totals={totals}
          disputed={totals ? sum(totals, "disputedUnits") : 0n}
          quota={quota}
        >
          {s.stopped ? null : (
            <div className="flex min-w-0 items-center justify-between gap-3 border-t border-slate-200 pt-3">
              <p className={muted}>
                {w("整张 Share 停止接新单，进行中的请求照常完成", "The whole Share stops new orders. Running requests still finish.")}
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
    </div>
  );
}

/** A Share without a place in the order: name, state and one action. */
function ShareCard({
  list,
  sub,
  chip = true,
  note,
  action,
  children,
}: {
  list: Supply[];
  sub?: React.ReactNode;
  /** Ready to list needs no state. */
  chip?: boolean;
  note?: React.ReactNode;
  action?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const w = useWords();
  const s = lead(list);
  const { tone, label } = supplyState(w, s.reason, s);
  return (
    <li className={cardClass(chip && children ? tone : "ok", chip && !children)}>
      <div className="flex min-h-[3.25rem] min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5 px-3 py-2">
        <div className="grid min-w-0 flex-1 basis-56 gap-0.5">
          <div className="flex min-w-0 items-center gap-2">
            <ShareName s={s} />
            {chip ? <StatusChip tone={tone}>{label}</StatusChip> : null}
          </div>
          {sub ? <p className={"flex min-w-0 " + muted}>{sub}</p> : null}
          {note ? <div className={"min-w-0 [overflow-wrap:anywhere] " + muted}>{note}</div> : null}
        </div>
        {action}
      </div>
      {children}
    </li>
  );
}

/** Listed, but not in the order of a model yet, or shown for the whole Share. */
export function ListedCard(props: Parameters<typeof ListingBar>[0]) {
  const chosen = props.list.filter((x) => x.selected);
  return (
    <ShareCard list={props.list} sub={props.model || !chosen.length ? undefined : <ModelLine list={chosen} />}>
      <ListingBar {...props} />
    </ShareCard>
  );
}

/** Ready to list, for `model` or with everything it can sell. */
export function ReadyCard({
  list,
  model,
  listed,
  seller,
}: {
  list: Supply[];
  model?: string;
  /** Already sells other models. */
  listed: boolean;
  seller: SellerContext;
}) {
  const w = useWords();
  const rows = list.filter((x) => x.available && (!model || x.model === model));
  const s = rows[0] ?? list[0];
  const offer = model ? offersOf(rows)[0] : undefined;
  return (
    <ShareCard
      list={list}
      chip={false}
      sub={offer ? offerText(w, { ...offer, requests7d: undefined }, seller.fee) : model ? undefined : <ModelLine list={rows} />}
      note={
        listed
          ? w("这张 Share 已在售其他模型", "This Share already sells other models")
          : (s.schedule?.ended && supplyState(w, lead(list).reason, s).fix) || availableText(w, rows)
      }
      action={
        <Button
          className="h-9 shrink-0"
          size="sm"
          variant={listed ? "outline" : "primary"}
          isDisabled={seller.busy || !seller.canList || !s.schedule}
          onPress={() => seller.edit(s, false, listed && model ? offersOf(rows).map(targetId) : undefined)}
        >
          {listed ? w("加上这个模型", "Add this model") : w("设置并挂售", "Review and list")}
        </Button>
      }
    />
  );
}

export function BlockedCard({ list, seller }: { list: Supply[]; seller: SellerContext }) {
  const w = useWords();
  const s = lead(list);
  const { fix } = supplyState(w, s.reason, s);
  return (
    <ShareCard
      list={list}
      note={
        <>
          {fix}
          <UsageEvidence s={s} />
        </>
      }
      // The wrapper keeps the request out of the layout of a wide row.
      action={
        <div className="min-w-0 empty:hidden [&>span]:mt-0">
          <SourceReview s={s} suggestions={seller.suggestions} done={seller.reload} />
        </div>
      }
    />
  );
}
