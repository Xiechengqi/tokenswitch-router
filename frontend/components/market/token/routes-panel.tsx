"use client";
/* For the Router owner: where every request goes, while it happens. The page
 * reads only; routing itself is not changed from here. */
import * as React from "react";
import { priceBadge } from "./pricing";
import {
  Activity,
  ArrowRight,
  ChevronRight,
  CircleCheck,
  CircleDot,
  CircleOff,
  Shuffle,
  TriangleAlert,
  X,
} from "lucide-react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { DetailRows } from "@/components/common/detail-rows";
import { RentalStat, StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import {
  CopyValue,
  Dialog,
  Empty,
  heading,
  modelName,
  money,
  money4,
  More,
  muted,
  Provider,
  tab,
  useData,
  useWords,
  type Words,
} from "./common";
import { apiNames } from "./endpoints";
import { names as labelNames, TONES } from "./order-text";
import { Affinity } from "./route-affinity";
import { Dot, duration, INK, nameOf, timeOf, whenOf } from "./route-text";
import { Scheduling } from "./orders";
import { pickName, RouteFlow, type Target } from "./route-flow";
import {
  hopState,
  supplyByModel,
  type Candidate,
  type Decision,
  type Hop,
  type Names,
  type Overview,
  type RouteDetail,
  type RouteItem,
  type RoutePage,
} from "./route-model";
import { supplyState } from "./supply-state";

type Labels = Record<string, string>;
const RANGES = ["quarter", "day", "week"] as const;
type Range = (typeof RANGES)[number];
const VIEWS = ["live", "sessions", "buyers", "accounts"] as const;
type View = (typeof VIEWS)[number];
/** A week is summed from every attempt in it, so it is asked for less often. */
const REFRESH: Record<Range, number> = { quarter: 5000, day: 15_000, week: 120_000 };

/** Supply states read as sellers see them, everything else as in orders. */
function reasonText(w: Words, labels: Labels, code: string) {
  const state = supplyState(w, code).label;
  return state === code ? (labels[code] ?? code) : state;
}

function hopText(w: Words, labels: Labels, hop: Hop, now: number): { tone: RentalTone; text: string } {
  const s = hopState(hop, now);
  if (s.kind === "waiting")
    return { tone: s.silent ? "warn" : "info", text: w("已等 ", "waiting ") + duration(w, s.ms ?? 0) };
  if (s.kind === "failed")
    return { tone: "danger", text: labels[hop.result ?? ""] ?? hop.result ?? w("失败", "Failed") };
  const first = s.ms == null ? "" : w("首字 ", "first output ") + duration(w, s.ms);
  if (s.kind === "answering") return { tone: "info", text: first || w("已响应", "answering") };
  if (s.kind === "done") return { tone: "ok", text: first || w("完成", "done") };
  return { tone: "idle", text: labels[hop.result ?? ""] ?? hop.result ?? w("已结束", "ended") };
}

function stateText(w: Words, labels: Labels, c: Candidate, now: number): { tone: RentalTone; text: string } {
  const why = c.reason ? reasonText(w, labels, c.reason) : "";
  const left = c.until && c.until > now ? duration(w, c.until - now) : "";
  switch (c.state) {
    case "chosen":
      return { tone: "ok", text: c.sticky ? w("选中 · 延续会话", "Chosen · same session") : w("选中", "Chosen") };
    case "ready":
      return { tone: "ok", text: w("可用", "Ready") };
    case "busy":
      return { tone: "warn", text: why || w("并发已满", "Full") };
    case "cooldown":
      return { tone: "warn", text: [w("冷却", "Resting"), left, why].filter(Boolean).join(" · ") };
    case "price":
      return { tone: "idle", text: w("超出限价", "Over the price cap") };
    case "reach":
      return { tone: "idle", text: w("此用户的账号数已达上限", "Over this buyer's account limit") };
    case "tried":
      return { tone: "idle", text: w("本单已试过", "Already tried") };
    case "blocked":
      return { tone: "danger", text: w("此 Share 已屏蔽该买家", "Buyer blocked on this Share") };
    case "seller":
      return { tone: "danger", text: w("卖家资格未通过", "Seller not eligible") };
    default: {
      const state = supplyState(w, c.reason ?? "");
      return { tone: state.tone, text: why || w("不可用", "Unavailable") };
    }
  }
}

export function Routes({ version }: { version: number }) {
  const w = useWords();
  const { locale } = useLocaleText();
  const labels = labelNames(w);
  const [view, setView] = React.useState<View>("live");
  const [range, setRange] = React.useState<Range>("day");
  const [picked, pick] = React.useState<Target>();
  const [problem, setProblem] = React.useState(false);
  const [live, setLive] = React.useState(true);
  const [pages, setPages] = React.useState<string[]>([]);
  const [open, setOpen] = React.useState<RouteItem>();
  const overview = useData<Overview>(
    view === "live" ? "admin/routes/overview?range=" + range : null,
    version,
    live ? REFRESH[range] : 0,
  );
  const query = new URLSearchParams();
  if (picked) query.set(picked.kind, picked.id);
  if (problem) query.set("problem", "true");
  const before = pages.at(-1);
  if (before) query.set("before", before);
  const list = useData<RoutePage>(
    view === "live" ? "admin/routes" + (query.size ? "?" + query : "") : null,
    version,
    // An older page no longer changes. A filter may search a whole week.
    !live || before ? 0 : picked || problem ? 5000 : 2000,
  );
  // The last answer stays up while another range or filter loads.
  const [lastOverview, keepOverview] = React.useState<Overview>();
  const [lastPage, keepPage] = React.useState<RoutePage>();
  React.useEffect(() => overview.data && keepOverview(overview.data), [overview.data]);
  React.useEffect(() => list.data && keepPage(list.data), [list.data]);
  const totals = overview.data ?? (overview.loading ? lastOverview : undefined);
  const page = list.data ?? (list.loading ? lastPage : undefined);
  const choose = (next?: Target) => {
    pick(next);
    setPages([]);
  };
  /** From any page to the requests behind a name. */
  const trace = (next: Target) => {
    choose(next);
    setOpen(undefined);
    setView("live");
  };
  const viewName = {
    live: w("实时", "Live"),
    sessions: w("会话", "Conversations"),
    buyers: w("用户", "Buyers"),
    accounts: w("账号", "Accounts"),
  };
  const tabs = React.useRef<HTMLDivElement>(null);
  const rangeName = { quarter: w("15 分钟", "15 min"), day: w("24 小时", "24 hours"), week: w("7 天", "7 days") };
  const s = totals?.stats;
  const percent = (part: number, whole: number) => (whole ? ((100 * part) / whole).toFixed(1) + "%" : "—");
  const shares = { ...totals?.names, ...page?.names };
  const shown = open && (page?.items.find((x) => x.id === open.id) ?? open);
  return (
    <div className="grid min-w-0 grid-cols-1 gap-5">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <div
          ref={tabs}
          role="tablist"
          aria-label={w("链路视角", "Routing views")}
          className="flex min-w-0 items-center gap-1 overflow-x-auto max-sm:basis-full"
          onKeyDown={(e) => {
            const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
            if (!step) return;
            e.preventDefault();
            const at = (VIEWS.indexOf(view) + step + VIEWS.length) % VIEWS.length;
            setView(VIEWS[at]);
            (tabs.current?.children[at] as HTMLElement | undefined)?.focus();
          }}
        >
          {VIEWS.map((id) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={id === view}
              tabIndex={id === view ? 0 : -1}
              className={tab(id === view)}
              onClick={() => setView(id)}
            >
              {viewName[id]}
            </button>
          ))}
        </div>
        <span role="group" aria-label={w("时间范围", "Range")} className="flex gap-1 sm:ml-auto">
          {RANGES.map((id) => (
            <button
              key={id}
              type="button"
              aria-pressed={id === range}
              className={tab(id === range)}
              onClick={() => setRange(id)}
            >
              {rangeName[id]}
            </button>
          ))}
        </span>
        <button
          type="button"
          aria-pressed={live}
          className={tab(live) + " max-sm:ml-auto"}
          title={live ? w("点按暂停自动刷新", "Pause updates") : w("点按恢复自动刷新", "Resume updates")}
          onClick={() => setLive(!live)}
        >
          <CircleDot aria-hidden className={"size-3.5" + (live ? " animate-pulse motion-reduce:animate-none" : "")} />
          {live ? w("自动刷新", "Auto refresh") : w("已暂停", "Paused")}
        </button>
      </div>
      {view === "live" ? (
        <>
          <section aria-labelledby="routes-flow" className="grid min-w-0 gap-3">
            <h3 id="routes-flow" className={heading}>
              {w("请求流向", "Request flow")}
            </h3>
            {overview.error ? <Alert status="danger">{overview.error}</Alert> : null}
            {s ? (
              <dl className="grid min-w-0 grid-cols-2 gap-2 sm:grid-cols-4">
                <RentalStat
                  icon={Activity}
                  label={w("请求", "Requests")}
                  value={s.orders.toLocaleString()}
                  hint={
                    s.active ? s.active + w(" 个进行中", " in progress") : w("当前没有进行中的", "None in progress")
                  }
                />
                <RentalStat
                  icon={CircleCheck}
                  label={w("成功率", "Success rate")}
                  value={percent(s.succeeded, s.judged)}
                  hint={w("不含买家自己取消或出错", "Excludes buyer stops and errors")}
                />
                <RentalStat
                  icon={Shuffle}
                  label={w("换池救回", "Saved by switching")}
                  value={s.switched ? s.rescued + " / " + s.switched : "—"}
                  hint={
                    s.switched
                      ? w("成功 / 换过 Share 的请求", "Succeeded / switched Share")
                      : w("没有请求换过 Share", "No request switched")
                  }
                />
                <RentalStat
                  icon={CircleOff}
                  label={w("未接单", "Not accepted")}
                  value={s.refused.toLocaleString()}
                  hint={w("没有选到 Share，未产生费用", "No Share chosen, not charged")}
                />
              </dl>
            ) : null}
            {!totals ? (
              overview.loading ? (
                <Empty>{w("正在加载…", "Loading…")}</Empty>
              ) : null
            ) : totals.flows.length || Object.keys(totals.refused).length ? (
              <RouteFlow data={totals} names={totals.names} picked={picked} pick={choose} />
            ) : (
              <Empty>{w("这段时间没有请求", "No requests in this period")}</Empty>
            )}
          </section>

          <section aria-labelledby="routes-list" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <h3 id="routes-list" className={heading}>
                {w("请求链路", "Request paths")}
              </h3>
              {picked ? (
                <button
                  type="button"
                  className={tab(true) + " min-w-0 max-w-full shrink"}
                  aria-label={w("取消筛选 ", "Clear filter ") + pickName(w, shares, picked)}
                  onClick={() => choose()}
                >
                  <span className="truncate">{pickName(w, shares, picked)}</span>
                  <X aria-hidden className="size-3.5 shrink-0" />
                </button>
              ) : null}
              <button
                type="button"
                aria-pressed={problem}
                className={tab(problem) + " ml-auto"}
                title={w(
                  "失败、中断、换过 Share、超过 30 秒没有响应，以及未接单的请求",
                  "Failed, interrupted, switched Share, silent for over 30 s, or not accepted",
                )}
                onClick={() => {
                  setProblem(!problem);
                  setPages([]);
                }}
              >
                <TriangleAlert aria-hidden className="size-3.5" />
                {w("只看异常", "Problems only")}
              </button>
            </div>
            {list.error ? <Alert status="danger">{list.error}</Alert> : null}
            {!page ? (
              list.loading ? (
                <Empty>{w("正在加载…", "Loading…")}</Empty>
              ) : null
            ) : page.items.length ? (
              <ul
                aria-busy={!list.data}
                className={
                  "divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-300 bg-white text-sm transition-opacity motion-reduce:transition-none" +
                  (list.data ? "" : " opacity-60")
                }
              >
                {page.items.map((item) => (
                  <Row
                    key={item.id}
                    item={item}
                    names={page.names}
                    now={page.nowMs}
                    labels={labels}
                    locale={locale}
                    select={() => setOpen(item)}
                  />
                ))}
              </ul>
            ) : (
              <Empty>
                {problem
                  ? w("没有异常请求", "No problem requests")
                  : picked
                    ? w("没有符合筛选的请求", "No matching requests")
                    : w("还没有请求", "No requests yet")}
              </Empty>
            )}
            {page && (pages.length || page.hasMore) ? (
              <div className="flex items-center justify-end gap-2">
                {pages.length ? (
                  <span className={"mr-auto " + muted}>
                    {w("较早的请求，不自动刷新", "Older requests, not refreshed")}
                  </span>
                ) : null}
                <Button
                  size="sm"
                  className="h-9"
                  variant="outline"
                  isDisabled={!pages.length}
                  onPress={() => setPages(pages.slice(0, -1))}
                >
                  {w("上一页", "Previous")}
                </Button>
                <Button
                  size="sm"
                  className="h-9"
                  variant="outline"
                  isDisabled={!list.data?.hasMore}
                  onPress={() => {
                    const last = list.data?.items.at(-1);
                    if (last) setPages([...pages, last.atMs + "-" + last.id]);
                  }}
                >
                  {w("下一页", "Next")}
                </Button>
              </div>
            ) : null}
          </section>

          {totals ? <SupplyBoard data={totals} picked={picked} labels={labels} /> : null}
          <DetailRows>
            <Scheduling version={version} />
          </DetailRows>
        </>
      ) : (
        <Affinity view={view} range={range} live={live} version={version} trace={trace} />
      )}
      {shown ? (
        <RouteDialog
          key={shown.id}
          item={shown}
          names={shares}
          now={page?.nowMs ?? shown.atMs}
          labels={labels}
          locale={locale}
          trace={trace}
          close={() => setOpen(undefined)}
        />
      ) : null}
    </div>
  );
}

function outcome(w: Words, labels: Labels, item: RouteItem): { tone: RentalTone; text: string } {
  if (item.status === "refused")
    return { tone: "warn", text: labels[item.reason ?? ""] ?? w("未接单", "Not accepted") };
  return {
    tone: TONES[item.status] ?? "idle",
    text: labels[item.status] ?? item.status,
  };
}

function Row({
  item,
  names,
  now,
  labels,
  locale,
  select,
}: {
  item: RouteItem;
  names: Names;
  now: number;
  labels: Labels;
  locale: string;
  select: () => void;
}) {
  const w = useWords();
  const end = outcome(w, labels, item);
  const refused = item.status === "refused";
  const obstacles = Object.entries(item.obstacles ?? {}).sort((a, b) => b[1] - a[1]);
  const obstacle = (key: string) => {
    const [state, reason] = key.split(":");
    const why = reason && reasonText(w, labels, reason);
    const known: Record<string, string> = {
      cooldown: w("冷却中", "Resting") + (why ? w(`（${why}）`, ` (${why})`) : ""),
      busy: why || w("并发已满", "Full"),
      price: w("超出限价", "Over the price cap"),
      tried: w("已试过", "Already tried"),
      reach: w("用户账号数已达上限", "Buyer's account limit"),
      blocked: w("此 Share 已屏蔽该买家", "Buyer blocked on this Share"),
      seller: w("卖家资格未通过", "Seller not eligible"),
      ready: w("可用", "Ready"),
    };
    return known[state] ?? (why || state);
  };
  return (
    <li>
      <button
        type="button"
        onClick={select}
        className="grid w-full grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-1.5 px-3 py-2.5 text-left outline-none transition-colors hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring sm:px-4 lg:grid-cols-[13.5rem_minmax(0,1fr)_8.5rem_1rem] lg:items-center lg:gap-x-4"
      >
        <span className="grid min-w-0">
          <span className="truncate font-medium text-slate-900" title={item.model}>
            {modelName(item.model)}
          </span>
          <span className="truncate text-xs text-slate-500">
            <span className="tabular-nums text-slate-600">{whenOf(item.atMs, locale)}</span> ·{" "}
            {nameOf(names, item.buyer)}
          </span>
        </span>
        <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 text-xs max-lg:order-1 max-lg:col-span-2">
          {refused ? (
            <span className="text-slate-600">
              {obstacles.length
                ? obstacles.map(([code, n]) => obstacle(code) + (n > 1 ? " ×" + n : "")).join(w("、", ", "))
                : item.reason === "model_temporarily_unavailable"
                  ? w("没有 Share 挂售此模型", "No Share is listed for this model")
                  : w("未进入选路", "Stopped before routing")}
            </span>
          ) : (
            item.attempts.map((hop, i) => {
              const state = hopText(w, labels, hop, now);
              return (
                <React.Fragment key={hop.id}>
                  {i ? (
                    <ArrowRight aria-label={w("换到", "then")} className="size-3.5 shrink-0 text-slate-400" />
                  ) : null}
                  <span className="inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-md bg-slate-100 px-2 py-1">
                    {hop.supplier ? <Provider id={hop.supplier} logoOnly /> : null}
                    <span className="min-w-0 max-w-48 truncate text-slate-900" title={nameOf(names, hop.shareId)}>
                      {nameOf(names, hop.shareId)}
                    </span>
                    {hop.ppm != null ? (
                      <span className="min-w-0 tabular-nums text-slate-500">{priceBadge(hop.ppm, w)}</span>
                    ) : null}
                    <span className={"inline-flex shrink-0 items-center gap-1 tabular-nums " + INK[state.tone]}>
                      <Dot tone={state.tone} pulse={hop.finishedMs == null} />
                      {state.text}
                    </span>
                  </span>
                </React.Fragment>
              );
            })
          )}
        </span>
        <span className="grid min-w-0 justify-items-end text-right text-xs lg:justify-items-start lg:text-left">
          <span className={"inline-flex min-w-0 items-center gap-1.5 font-medium " + INK[end.tone]}>
            <Dot tone={end.tone} pulse={item.status === "active"} />
            {end.text}
          </span>
          <span className="tabular-nums text-slate-600">
            {refused
              ? (item.requests ?? 1) > 1
                ? item.requests + w(" 次", " times")
                : null
              : item.reason && item.reason !== "completed" && item.status !== "success"
                ? (labels[item.reason] ?? item.reason)
                : item.completedMs && BigInt(item.paidUnits ?? 0) > 0n
                  ? money4(item.paidUnits)
                  : null}
          </span>
        </span>
        <ChevronRight aria-hidden className="hidden size-4 text-slate-400 lg:block" />
      </button>
    </li>
  );
}

/** Shares in the order the next new conversation would try them. */
function SupplyBoard({ data, picked, labels }: { data: Overview; picked?: Target; labels: Labels }) {
  const w = useWords();
  const matches = (c: Candidate) =>
    picked?.kind === "supplier" ? c.supplier === picked.id : picked?.kind === "share" ? c.share === picked.id : true;
  const models = supplyByModel(data.supply).filter((m) =>
    picked?.kind === "model" ? m.model === picked.id : m.groups.some((g) => g.shares.some(matches)),
  );
  return (
    <section aria-labelledby="routes-supply" className="grid min-w-0 gap-2 border-t border-slate-200 pt-5">
      <h3 id="routes-supply" className={heading}>
        {w("供给状态", "Supply")}
        {models.length ? <span className="ml-1.5 tabular-nums text-slate-400">{models.length}</span> : null}
        <span className="ml-2 font-normal normal-case text-slate-600 max-sm:hidden">
          {w("按新会话的选择顺序排列", "In the order a new conversation tries them")}
        </span>
      </h3>
      {models.length ? (
        <div className="grid min-w-0 grid-cols-1 items-start gap-3 md:grid-cols-2 xl:grid-cols-3">
          {models.map((m) => (
            <article key={m.model} className="grid min-w-0 gap-1 rounded-xl border border-slate-300 bg-white px-4 py-3">
              <header className="flex min-w-0 items-center gap-2">
                <h4 className="min-w-0 truncate text-sm font-semibold text-slate-900" title={m.model}>
                  {modelName(m.model)}
                </h4>
                <span
                  className={"ml-auto shrink-0 text-xs " + (m.ready ? "text-slate-600" : "font-medium text-amber-800")}
                >
                  {m.ready ? m.ready + w(" 个可用", " ready") : w("当前无法接单", "Cannot serve now")}
                </span>
              </header>
              {m.groups.map((g) => {
                const next = g.shares.findIndex((c) => c.state === "ready");
                const row = (c: Candidate, i: number) => (
                  <CandidateRow
                    key={c.share + i}
                    c={c}
                    names={data.names}
                    now={data.nowMs}
                    labels={labels}
                    mark={i === next ? w("下一单", "Next") : undefined}
                  />
                );
                const rest = g.shares.length > 6 ? 5 : g.shares.length;
                return (
                  <div key={g.apis.join()} className="min-w-0">
                    <p className="pt-1 text-[11px] text-slate-500">{g.apis.map((a) => apiNames[a]).join(" · ")}</p>
                    <ul className="divide-y divide-slate-100">{g.shares.slice(0, rest).map(row)}</ul>
                    {rest < g.shares.length ? (
                      <More label={w(`另外 ${g.shares.length - rest} 个`, `${g.shares.length - rest} more`)}>
                        <ul className="divide-y divide-slate-100">
                          {g.shares.slice(rest).map((c, i) => row(c, i + rest))}
                        </ul>
                      </More>
                    ) : null}
                  </div>
                );
              })}
            </article>
          ))}
        </div>
      ) : (
        <Empty>{w("没有挂售中的 Share", "No Shares are listed")}</Empty>
      )}
      {data.unlisted.length && !picked ? (
        <p className={muted}>
          {w("没有 Share 挂售：", "No Share is listed for: ")}
          {data.unlisted.map(modelName).join(w("、", ", "))}
        </p>
      ) : null}
    </section>
  );
}

function CandidateRow({
  c,
  names,
  now,
  labels,
  mark,
}: {
  c: Candidate;
  names: Names;
  now: number;
  labels: Labels;
  mark?: string;
}) {
  const w = useWords();
  const state = stateText(w, labels, c, now);
  return (
    <li className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 py-1.5 text-xs">
      <span className="flex min-w-0 items-center gap-1.5">
        {c.supplier ? <Provider id={c.supplier} logoOnly /> : null}
        <span className="min-w-0 truncate font-medium text-slate-900" title={nameOf(names, c.share)}>
          {nameOf(names, c.share)}
        </span>
        {mark ? (
          <span className="shrink-0 rounded bg-sky-100 px-1.5 text-[11px] font-medium leading-4 text-sky-800">
            {mark}
          </span>
        ) : null}
        {c.member ? (
          <span
            className="shrink-0 rounded bg-slate-100 px-1.5 text-[11px] font-medium leading-4 text-slate-700"
            title={w("此用户平时固定使用的账号", "One of this buyer's usual accounts")}
          >
            {w("固定", "Usual")}
          </span>
        ) : null}
      </span>
      <span className="text-right tabular-nums text-slate-600">{c.ppm == null ? "" : priceBadge(c.ppm, w)}</span>
      <span className={"flex min-w-0 items-center gap-1.5 " + INK[state.tone]}>
        <Dot tone={state.tone} />
        <span className="min-w-0 [overflow-wrap:anywhere]">{state.text}</span>
      </span>
      {c.state === "excluded" ? (
        <span />
      ) : (
        <span
          className="text-right tabular-nums text-slate-600"
          title={w("账号进行中的请求 / 并发上限", "Requests on the account / its capacity")}
        >
          {w("账号并发 ", "Account ")}
          {c.active}
          {c.capacity == null ? "" : " / " + c.capacity}
        </span>
      )}
    </li>
  );
}

function RouteDialog({
  item,
  names,
  now,
  labels,
  locale,
  trace,
  close,
}: {
  item: RouteItem;
  names: Names;
  now: number;
  labels: Labels;
  locale: string;
  trace: (next: Target) => void;
  close: () => void;
}) {
  const w = useWords();
  // A running request may still switch, which adds a decision.
  const { data, error, loading } = useData<RouteDetail>(
    "admin/routes/" + item.id,
    item.attempts.length,
    item.status === "active" ? 3000 : 0,
  );
  const known = { ...names, ...data?.names };
  const end = outcome(w, labels, item);
  const decisions = data?.decisions ?? [];
  const session = decisions.find((d) => d.session)?.session;
  const positions = [...new Set([...decisions.map((d) => d.position), ...item.attempts.map((a) => a.position)])].sort(
    (a, b) => a - b,
  );
  return (
    <Dialog
      title={modelName(item.model)}
      subtitle={[
        whenOf(item.atMs, locale),
        apiNames[item.api],
        nameOf(known, item.buyer),
        item.keyId === "web" ? w("网页体验", "Web preview") : "Key " + (known[item.keyId] ?? w("已删除", "removed")),
      ].join(" · ")}
      close={close}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-slate-600">
        <StatusChip tone={end.tone}>{end.text}</StatusChip>
        {item.status !== "refused" && item.reason && item.reason !== "completed" ? (
          <span>{labels[item.reason] ?? item.reason}</span>
        ) : null}
        {(item.requests ?? 1) > 1 ? (
          <span>
            {w(`一分钟内相同的 ${item.requests} 次请求`, `${item.requests} identical requests within a minute`)}
          </span>
        ) : null}
        {item.completedMs ? (
          <span>
            {w("总耗时 ", "Took ")}
            {duration(w, item.completedMs - item.atMs)}
          </span>
        ) : null}
        {item.completedMs && item.paidUnits ? (
          <span>
            {w("实付 ", "Paid ")}
            {money(item.paidUnits)}
          </span>
        ) : null}
      </div>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {loading && !data ? <p className={muted}>{w("正在加载…", "Loading…")}</p> : null}
      <ol className="grid min-w-0 gap-3">
        {positions.map((position) => (
          <Step
            key={position}
            position={position}
            decision={decisions.find((d) => d.position === position)}
            hop={item.attempts.find((a) => a.position === position)}
            names={known}
            now={Math.max(now, data?.nowMs ?? 0)}
            labels={labels}
            locale={locale}
            loaded={!!data}
          />
        ))}
      </ol>
      <div className="flex min-w-0 flex-wrap gap-2">
        {session ? (
          <Button size="sm" className="h-9" variant="outline" onPress={() => trace({ kind: "session", id: session })}>
            {w("此会话的请求", "This conversation")}
          </Button>
        ) : null}
        <Button
          size="sm"
          className="h-9"
          variant="outline"
          onPress={() => trace({ kind: "buyer", id: item.buyer, name: known[item.buyer] })}
        >
          {w("此用户的请求", "This buyer")}
        </Button>
      </div>
      {item.status === "refused" ? null : <CopyValue label={w("订单号", "Order ID")} value={item.id} />}
    </Dialog>
  );
}

/** One choice of a Share: what was weighed, then what the chosen one did. */
function Step({
  position,
  decision,
  hop,
  names,
  now,
  labels,
  locale,
  loaded,
}: {
  position: number;
  decision?: Decision;
  hop?: Hop;
  names: Names;
  now: number;
  labels: Labels;
  locale: string;
  loaded: boolean;
}) {
  const w = useWords();
  const state = hop && hopText(w, labels, hop, now);
  const rank = (c: Candidate) =>
    ["chosen", "ready", "busy", "cooldown", "price", "reach", "tried", "seller", "blocked", "excluded"].indexOf(
      c.state,
    );
  const candidates = [...(decision?.candidates ?? [])].sort(
    (a, b) => rank(a) - rank(b) || (a.ppm ?? Infinity) - (b.ppm ?? Infinity),
  );
  const facts: [string, string][] = hop
    ? [
        [w("选中原因", "Why this one"), labels[hop.why ?? ""] ?? hop.why ?? "—"],
        ...(hop.waitedMs ? [[w("排队", "Queued"), duration(w, hop.waitedMs)] as [string, string]] : []),
        [w("响应", "Response"), hop.headMs == null ? "—" : duration(w, hop.headMs - hop.startedMs)],
        [w("首字", "First output"), hop.outputMs == null ? "—" : duration(w, hop.outputMs - hop.startedMs)],
        [
          hop.finishedMs == null ? w("已用时", "So far") : w("用时", "Took"),
          duration(w, Math.max(0, (hop.finishedMs ?? now) - hop.startedMs)),
        ],
        ...(hop.http ? [["HTTP", String(hop.http)] as [string, string]] : []),
      ]
    : [];
  return (
    <li className="grid min-w-0 gap-2 rounded-lg border border-slate-300 p-3">
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
        <span className="font-semibold text-slate-900">
          {position === 1 ? w("首次选路", "First choice") : w(`第 ${position} 次选路`, `Choice ${position}`)}
        </span>
        <span className="text-xs tabular-nums text-slate-500">
          {timeOf(decision?.atMs ?? hop?.startedMs ?? 0, locale)}
        </span>
        <span className={"ml-auto inline-flex items-center gap-1.5 text-xs font-medium " + INK[state?.tone ?? "warn"]}>
          <Dot tone={state?.tone ?? "warn"} pulse={!!hop && hop.finishedMs == null} />
          {state?.text ??
            (decision?.reason ? (labels[decision.reason] ?? decision.reason) : w("没有选到 Share", "No Share chosen"))}
        </span>
      </div>
      {hop ? (
        <>
          <p className="flex min-w-0 items-center gap-1.5 text-xs">
            {hop.supplier ? <Provider id={hop.supplier} logoOnly /> : null}
            <span className="min-w-0 truncate font-medium text-slate-900">{nameOf(names, hop.shareId)}</span>
            {hop.ppm != null ? <span className="tabular-nums text-slate-600">{priceBadge(hop.ppm, w)}</span> : null}
          </p>
          <dl className="grid grid-cols-[repeat(auto-fit,minmax(5.5rem,1fr))] gap-x-3 gap-y-1.5 text-xs">
            {facts.map(([label, value]) => (
              <div key={label} className="min-w-0">
                <dt className="text-slate-500">{label}</dt>
                <dd className="tabular-nums text-slate-900">{value}</dd>
              </div>
            ))}
          </dl>
          {hopState(hop, now).kind === "failed" ? (
            <p className={muted}>
              {hop.retrySafe
                ? w(
                    "已证实未执行，可以安全换到下一个 Share。",
                    "Proven not executed, so another Share could take over.",
                  )
                : w(
                    "无法证实是否已执行，为避免重复扣费没有换 Share。",
                    "It may have run, so no other Share was tried.",
                  )}
            </p>
          ) : null}
        </>
      ) : null}
      {candidates.length ? (
        <div className="min-w-0 border-t border-slate-200 pt-1.5">
          <p className="text-[11px] text-slate-500">
            {w(`当时的 ${candidates.length} 个 Share`, `${candidates.length} Shares at that moment`)}
          </p>
          <ul className="divide-y divide-slate-100">
            {candidates.map((c) => (
              <CandidateRow key={c.share} c={c} names={names} now={decision!.atMs} labels={labels} />
            ))}
          </ul>
        </div>
      ) : loaded ? (
        <p className={muted}>
          {decision
            ? decision.reason === "model_temporarily_unavailable"
              ? w("当时没有 Share 挂售此模型。", "No Share was listed for this model at that moment.")
              : w("请求在选路之前就被拒绝。", "The request was refused before routing.")
            : w(
                "没有留下候选记录（早于此功能，或已超过 7 天）。",
                "No candidates recorded: before this feature, or over 7 days ago.",
              )}
        </p>
      ) : null}
    </li>
  );
}
