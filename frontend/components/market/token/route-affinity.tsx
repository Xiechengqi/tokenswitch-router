"use client";
/* How traffic is spread over people and upstream accounts: whether each
 * conversation stays on one Share, how many accounts a buyer reaches, and who
 * was on an account before it got into trouble. */
import * as React from "react";
import {
  ArrowRight,
  CircleOff,
  Link2,
  MessagesSquare,
  Pin,
  Shuffle,
  TriangleAlert,
  Users,
  type LucideIcon,
} from "lucide-react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { RentalStat, StatusChip, type RentalTone } from "@/components/dashboard/share-market/rental-ui";
import {
  api,
  Dialog,
  Empty,
  field,
  heading,
  modelName,
  money2,
  muted,
  Provider,
  tab,
  useAction,
  useData,
  useWords,
  type Words,
} from "./common";
import { OperationDialog, type Operation } from "./orders";
import type { Target } from "./route-flow";
import {
  moveReasons,
  type AccountEvent,
  type AccountRow,
  type AffinityData,
  type Conversation,
  type Names,
  type Partner,
  type Suspect,
} from "./route-model";
import { nameOf, whenOf } from "./route-text";

const KINDS = ["banned", "login_lost", "denied"] as const;
const panel = "divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-300 bg-white text-sm";
const link =
  "min-w-0 truncate rounded text-left font-medium text-slate-900 underline-offset-2 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
type Trace = (next: Target) => void;

const percent = (part: number, whole: number) => (whole ? Math.round((100 * part) / whole) + "%" : "—");
function moveText(w: Words, why: string) {
  return (
    {
      cheaper: w("有更便宜的供应商", "A cheaper supplier"),
      model: w("会话换了模型", "The model changed"),
      key: w("会话换了 Key", "The key changed"),
      unpinned: w("没有沿用上次的 Share", "Last Share not kept"),
      returned: w("回到原来的 Share", "Back to its own Share"),
      busy: w("原 Share 并发已满", "Last Share full"),
      cooldown: w("原 Share 冷却中", "Last Share resting"),
      price: w("原 Share 超出限价", "Last Share over the cap"),
      failover: w("原 Share 当场拒绝", "Last Share refused"),
      unsupported: w("原 Share 不提供此模型", "Last Share lacks the model"),
      unavailable: w("原 Share 不可用", "Last Share unavailable"),
    }[why] ?? why
  );
}
function kindText(w: Words, kind: string) {
  return (
    {
      banned: w("账号被封", "Banned"),
      login_lost: w("登录失效", "Login lost"),
      denied: w("拒绝访问", "Access denied"),
    }[kind] ?? kind
  );
}

const LEVELS: Record<Suspect["level"], RentalTone> = { high: "danger", medium: "warn", low: "idle" };
function levelText(w: Words, level: Suspect["level"]) {
  return { high: w("高度可疑", "Highly suspect"), medium: w("可疑", "Suspect"), low: w("证据不足", "Inconclusive") }[
    level
  ];
}

export function Affinity({
  view,
  range,
  live,
  version,
  trace,
}: {
  view: "sessions" | "buyers" | "accounts";
  range: string;
  live: boolean;
  version: number;
  trace: Trace;
}) {
  const w = useWords();
  const [changed, change] = React.useState(0);
  const { data, error, loading } = useData<AffinityData>(
    "admin/routes/affinity?range=" + range,
    version + changed,
    live ? (range === "week" ? 120_000 : 30_000) : 0,
  );
  const [last, keep] = React.useState<AffinityData>();
  React.useEffect(() => data && keep(data), [data]);
  const shown = data ?? (loading ? last : undefined);
  return (
    <div className={"grid min-w-0 grid-cols-1 gap-5" + (data ? "" : " opacity-60")} aria-busy={!data && loading}>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {!shown ? (
        loading ? (
          <Empty>{w("正在加载…", "Loading…")}</Empty>
        ) : null
      ) : view === "sessions" ? (
        <Sessions data={shown} trace={trace} />
      ) : view === "buyers" ? (
        <Buyers data={shown} trace={trace} />
      ) : (
        <Accounts data={shown} trace={trace} refresh={() => change((n) => n + 1)} />
      )}
    </div>
  );
}

type Stat = { icon: LucideIcon; label: string; value: string; hint: string };
function Stats({ items }: { items: Stat[] }) {
  return (
    <dl
      className={
        "grid min-w-0 grid-cols-2 gap-2 " +
        (items.length === 4 ? "sm:grid-cols-4" : "max-sm:[&>:last-child]:col-span-2 sm:grid-cols-3")
      }
    >
      {items.map((x) => (
        <RentalStat key={x.label} {...x} />
      ))}
    </dl>
  );
}

function Sessions({ data, trace }: { data: AffinityData; trace: Trace }) {
  const w = useWords();
  const s = data.stats;
  const reasons = moveReasons(s.moves);
  const most = Math.max(1, ...reasons.list.map((x) => x.n));
  return (
    <>
      <Stats
        items={[
          {
            icon: MessagesSquare,
            label: w("会话", "Conversations"),
            value: s.sessions.toLocaleString(),
            hint: s.continued + w(" 个有多次请求", " with several requests"),
          },
          {
            icon: Pin,
            label: w("固定在一个 Share", "Stayed on one Share"),
            value: percent(s.settled, s.continued),
            hint: s.settled + " / " + s.continued + w(" 个多次请求的会话", " with several requests"),
          },
          {
            icon: Shuffle,
            label: w("换 Share", "Moves"),
            value: reasons.total.toLocaleString(),
            hint: reasons.total
              ? w(`其中 ${reasons.avoidable} 次原 Share 仍可用`, `${reasons.avoidable} while the last one was free`)
              : w("没有会话换过 Share", "No conversation moved"),
          },
          {
            icon: Link2,
            label: w("带会话标识", "Named conversations"),
            value: percent(s.tagged, s.requests),
            hint: w("其余请求无法归到会话", "The rest cannot be followed"),
          },
        ]}
      />
      {reasons.total ? (
        <section aria-labelledby="move-reasons" className="grid min-w-0 gap-2">
          <h3 id="move-reasons" className={heading}>
            {w("换 Share 的原因", "Why they moved")}
          </h3>
          <ul className="grid min-w-0 gap-2 rounded-xl border border-slate-300 bg-white px-4 py-3 text-xs">
            {reasons.list.map((x) => (
              <li
                key={x.why}
                className="grid min-w-0 grid-cols-[minmax(0,1fr)_3rem] items-center gap-x-3 gap-y-1 sm:grid-cols-[13rem_minmax(0,1fr)_3rem]"
              >
                <span className="flex min-w-0 items-center gap-1.5 text-slate-900">
                  <span className="truncate">{moveText(w, x.why)}</span>
                  {x.avoidable ? (
                    <span className="shrink-0 rounded bg-amber-100 px-1.5 text-[11px] font-medium leading-4 text-amber-800">
                      {w("可避免", "Avoidable")}
                    </span>
                  ) : null}
                </span>
                <span className="h-2 overflow-hidden rounded-full bg-slate-100 max-sm:order-1 max-sm:col-span-2">
                  <span
                    className={"block h-full rounded-full " + (x.avoidable ? "bg-amber-500" : "bg-slate-400")}
                    style={{ width: Math.max(2, (100 * x.n) / most) + "%" }}
                  />
                </span>
                <span className="text-right tabular-nums text-slate-900">{x.n.toLocaleString()}</span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      <section aria-labelledby="session-list" className="grid min-w-0 gap-2">
        <Heading
          id="session-list"
          title={w("会话", "Conversations")}
          total={s.sessions}
          shown={data.conversations.length}
          hint={w("换得最多的在前", "Most moves first")}
        />
        {data.conversations.length ? (
          <ul className={panel}>
            {data.conversations.map((x) => (
              <SessionRow key={x.id} x={x} names={data.names} open={() => trace({ kind: "session", id: x.id })} />
            ))}
          </ul>
        ) : (
          <Empty>{w("这段时间没有带会话标识的请求", "No named conversations in this period")}</Empty>
        )}
      </section>
    </>
  );
}

function Heading({
  id,
  title,
  total,
  shown,
  hint,
}: {
  id: string;
  title: string;
  total?: number;
  shown?: number;
  hint?: string;
}) {
  const w = useWords();
  const cut = total && shown && shown < total ? w(`，显示前 ${shown} 个`, `, first ${shown} shown`) : "";
  return (
    <h3 id={id} className={heading}>
      {title}
      {total ? <span className="ml-1.5 tabular-nums text-slate-400">{total}</span> : null}
      {hint ? (
        <span className="ml-2 font-normal normal-case text-slate-600 max-sm:hidden">
          {hint}
          {cut}
        </span>
      ) : null}
    </h3>
  );
}

function SessionRow({ x, names, open }: { x: Conversation; names: Names; open: () => void }) {
  const w = useWords();
  const { locale } = useLocaleText();
  const share = (id: string) => (
    <span className="max-w-40 truncate rounded-md bg-slate-100 px-2 py-1 text-slate-900" title={nameOf(names, id)}>
      {nameOf(names, id)}
    </span>
  );
  return (
    <li>
      <button
        type="button"
        onClick={open}
        className="grid w-full grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-1.5 px-3 py-2.5 text-left outline-none transition-colors hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring sm:px-4 lg:grid-cols-[15rem_minmax(0,1fr)_8rem] lg:items-center"
      >
        <span className="grid min-w-0">
          <span className="truncate font-medium text-slate-900">{nameOf(names, x.buyer)}</span>
          <span className="truncate text-xs text-slate-600" title={x.models.map(modelName).join(", ")}>
            {w("会话 ", "Conversation ") + x.id.slice(0, 6)} · {x.models.map(modelName).join(w("、", ", "))}
          </span>
        </span>
        <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 text-xs max-lg:order-1 max-lg:col-span-2">
          {x.moves.length ? (
            <>
              {x.moved > x.moves.length ? <span className="text-slate-500">…</span> : null}
              {share(x.moves[0].from)}
              {x.moves.map((m, i) => (
                <React.Fragment key={i}>
                  <span className="inline-flex items-center gap-1 text-slate-600" title={whenOf(m.atMs, locale)}>
                    <ArrowRight aria-label={w("换到", "then")} className="size-3.5 shrink-0 text-slate-400" />
                    {moveText(w, m.why)}
                  </span>
                  {share(m.to)}
                </React.Fragment>
              ))}
            </>
          ) : (
            <span className="text-slate-600">
              {x.requests > 1 ? w("一直在同一个 Share", "One Share throughout") : w("只有一次请求", "A single request")}
            </span>
          )}
        </span>
        <span className="grid justify-items-end text-xs tabular-nums text-slate-600">
          <span className={x.moved ? "font-medium text-amber-800" : ""}>
            {x.moved ? w(`换了 ${x.moved} 次`, `${x.moved} moves`) : w("未换过", "No moves")}
          </span>
          <span>
            {x.requests} {w("次请求", x.requests === 1 ? "request" : "requests")}
          </span>
        </span>
      </button>
    </li>
  );
}

/** Who shares the traffic of one row, the heaviest first. */
function Partners({
  rows,
  total,
  count,
  names,
  suspects,
  pick,
}: {
  rows: Pick<Partner, "id" | "attempts">[];
  total: number;
  count: number;
  names: Names;
  /** Marks those the evidence points to. */
  suspects?: Suspect[];
  pick: (id: string) => void;
}) {
  const w = useWords();
  const [all, showAll] = React.useState(false);
  const shown = all ? rows : rows.slice(0, 5);
  const flagged = (id: string) => suspects?.find((s) => s.id === id && s.level !== "low")?.level;
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-1.5 text-xs">
      {shown.map((p) => (
        <button
          key={p.id}
          type="button"
          onClick={() => pick(p.id)}
          title={nameOf(names, p.id) + " · " + p.attempts.toLocaleString() + w(" 次请求", " requests")}
          className="inline-flex min-h-7 min-w-0 max-w-full items-center gap-1.5 rounded-md bg-slate-100 px-2 text-slate-900 outline-none transition-colors hover:bg-slate-200 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          {flagged(p.id) ? (
            <TriangleAlert
              aria-label={levelText(w, flagged(p.id)!)}
              className={"size-3.5 shrink-0 " + (flagged(p.id) === "high" ? "text-rose-600" : "text-amber-600")}
            />
          ) : null}
          <span className="max-w-44 truncate">{nameOf(names, p.id)}</span>
          <span className="shrink-0 tabular-nums text-slate-600">{percent(p.attempts, total)}</span>
        </button>
      ))}
      {!all && rows.length > shown.length ? (
        <button
          type="button"
          onClick={() => showAll(true)}
          className="min-h-7 rounded-md px-1.5 text-slate-600 outline-none hover:text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          {w(`另外 ${count - shown.length} 个`, `${count - shown.length} more`)}
        </button>
      ) : count > shown.length ? (
        <span className="text-slate-600">{w(`另外 ${count - shown.length} 个`, `${count - shown.length} more`)}</span>
      ) : null}
    </span>
  );
}

function Buyers({ data, trace }: { data: AffinityData; trace: Trace }) {
  const w = useWords();
  const { group, daily } = data.limits;
  const suspect = data.suspects.filter((s) => s.level !== "low").length;
  return (
    <>
      <Stats
        items={[
          {
            icon: Users,
            label: w("用户", "Buyers"),
            value: data.stats.buyers.toLocaleString(),
            hint: w("用过 ", "On ") + data.stats.accounts + w(" 个上游账号", " upstream accounts"),
          },
          {
            icon: Shuffle,
            label: w("单日最多账号", "Most accounts in a day"),
            value: String(data.buyers[0]?.peakDay ?? 0),
            hint: group
              ? w(`每家 ${group} 个，一天最多 ${daily}`, `${group} per supplier, ${daily} a day at most`)
              : w("未限制每个用户的账号数", "No limit per buyer"),
          },
          {
            icon: TriangleAlert,
            label: w("可疑用户", "Suspect buyers"),
            value: suspect.toLocaleString(),
            hint: w("最近 30 天，按账号出事的关联", "Last 30 days, by lost accounts"),
          },
        ]}
      />
      {data.suspects.length ? <Suspects data={data} trace={trace} /> : null}
      <section aria-labelledby="buyer-list" className="grid min-w-0 gap-2">
        <Heading
          id="buyer-list"
          title={w("用户", "Buyers")}
          total={data.stats.buyers}
          shown={data.buyers.length}
          hint={w("碰过账号最多的在前", "Most accounts first")}
        />
        {data.buyers.length ? (
          <ul className={panel}>
            {data.buyers.map((b) => (
              <li
                key={b.id}
                className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-2 px-3 py-2.5 sm:px-4 lg:grid-cols-[17rem_minmax(0,1fr)_9rem] lg:items-center"
              >
                <span className="grid min-w-0">
                  <button
                    type="button"
                    className={link}
                    onClick={() => trace({ kind: "buyer", id: b.id, name: data.names[b.id] })}
                  >
                    {nameOf(data.names, b.id)}
                  </button>
                  <span className="truncate text-xs tabular-nums text-slate-600">
                    {[
                      b.requests + w(" 次请求", " requests"),
                      b.sessions + w(" 个会话", " conversations"),
                      b.keys > 1 ? b.keys + w(" 个 Key", " keys") : "",
                      b.paidUnits ? money2(b.paidUnits) : "",
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </span>
                <span className="min-w-0 max-lg:order-1 max-lg:col-span-2">
                  <Partners
                    rows={b.partners}
                    total={b.attempts}
                    count={b.accounts}
                    names={data.names}
                    pick={(id) => trace({ kind: "account", id, name: data.names[id] })}
                  />
                </span>
                <span className="grid justify-items-end text-xs tabular-nums text-slate-600">
                  <span className="font-medium text-slate-900">
                    {b.accounts} {w("个账号", b.accounts === 1 ? "account" : "accounts")}
                  </span>
                  <span className={group && b.peakDay > daily ? "font-medium text-amber-800" : ""}>
                    {w("单日最多 ", "Up to ")}
                    {b.peakDay}
                    {w("", " a day")}
                  </span>
                </span>
              </li>
            ))}
          </ul>
        ) : (
          <Empty>{w("这段时间没有请求", "No requests in this period")}</Empty>
        )}
      </section>
    </>
  );
}

/** Evidence, not a verdict: how far each buyer's losses are from chance. */
function Suspects({ data, trace }: { data: AffinityData; trace: Trace }) {
  const w = useWords();
  const [all, showAll] = React.useState(false);
  const clear = data.suspects.filter((s) => s.level !== "low");
  const rows = all ? data.suspects : clear;
  const rate = (part: number, whole: number) => percent(part, whole);
  return (
    <section aria-labelledby="suspect-list" className="grid min-w-0 gap-2">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <h3 id="suspect-list" className={clear.length ? heading.replace("text-slate-500", "text-amber-700") : heading}>
          {w("嫌疑排名", "Suspects")}
          {clear.length ? <span className="ml-1.5 tabular-nums text-amber-600">{clear.length}</span> : null}
        </h3>
        {data.suspects.length > clear.length ? (
          <button type="button" aria-pressed={all} className={tab(all) + " ml-auto"} onClick={() => showAll(!all)}>
            {w("包括证据不足的", "Include inconclusive")}
          </button>
        ) : null}
      </div>
      {rows.length ? (
        <ul className={panel}>
          {rows.map((s) => (
            <li
              key={s.id}
              className="grid min-w-0 grid-cols-1 gap-x-4 gap-y-2 px-3 py-2.5 sm:px-4 lg:grid-cols-[17rem_minmax(0,1fr)] lg:items-center"
            >
              <span className="flex min-w-0 items-center gap-2">
                <StatusChip tone={LEVELS[s.level]}>{levelText(w, s.level)}</StatusChip>
                <button
                  type="button"
                  className={link}
                  onClick={() => trace({ kind: "buyer", id: s.id, name: data.names[s.id] })}
                >
                  {nameOf(data.names, s.id)}
                </button>
              </span>
              <span className="grid min-w-0 gap-0.5 text-xs text-slate-600">
                <span className="text-slate-900">
                  {w(
                    `用过 ${s.used} 个账号，${s.lost} 个随后出事（${rate(s.lost, s.used)}）。同类账号整体 ${rate(s.allLost, s.allUsed)}`,
                    `${s.lost} of ${s.used} accounts used were lost soon after (${rate(s.lost, s.used)}), against ${rate(s.allLost, s.allUsed)} overall`,
                  )}
                </span>
                <span className="[overflow-wrap:anywhere]">
                  {s.accounts.map((id) => nameOf(data.names, id)).join(w("、", ", "))}
                  {s.level === "high" && data.limits.group
                    ? w(" · 已停止为其补充新账号", " · gets no further accounts")
                    : ""}
                </span>
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <Empty>{w("出事的账号没有指向某个用户", "The lost accounts do not point to anyone")}</Empty>
      )}
    </section>
  );
}

function eventState(w: Words, e: AccountEvent): { tone: RentalTone; text: string } {
  if (e.dismissedMs) return { tone: "idle", text: w("误报", "False alarm") };
  if (e.recoveredMs) return { tone: "ok", text: w("已恢复", "Recovered") };
  return { tone: e.kind === "banned" ? "danger" : "warn", text: kindText(w, e.kind) };
}

function Accounts({ data, trace, refresh }: { data: AffinityData; trace: Trace; refresh: () => void }) {
  const w = useWords();
  const { locale } = useLocaleText();
  const [marking, mark] = React.useState<AccountRow>();
  const [operation, operate] = React.useState<Operation>();
  const [settled, showSettled] = React.useState(false);
  const isOpen = (e: AccountEvent) => !e.dismissedMs && !e.recoveredMs;
  const open = data.events.filter(isOpen);
  const events = settled ? data.events : open;
  const source: Record<string, string> = {
    order: w("请求被上游拒绝", "A request was refused"),
    health: w("Client 上报", "Reported by the Client"),
    manual: w("站长标记", "Marked by you"),
  };
  const crowded = data.accounts.reduce<AccountRow | undefined>(
    (a, b) => (b.users > (a?.users ?? 0) ? b : a),
    undefined,
  );
  return (
    <>
      <Stats
        items={[
          {
            icon: Link2,
            label: w("上游账号", "Upstream accounts"),
            value: data.stats.accounts.toLocaleString(),
            hint: w("这段时间接过请求的", "Served in this period"),
          },
          {
            icon: Users,
            label: w("一个账号最多用户", "Most buyers on one"),
            value: String(crowded?.users ?? 0),
            hint: crowded ? nameOf(data.names, crowded.id) : "—",
          },
          {
            icon: CircleOff,
            label: w("未恢复的风控事件", "Open account events"),
            value: String(open.length),
            hint: w("最近 30 天", "Last 30 days"),
          },
        ]}
      />
      <section aria-labelledby="account-events" className="grid min-w-0 gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h3
            id="account-events"
            className={open.length ? heading.replace("text-slate-500", "text-amber-700") : heading}
          >
            {w("风控事件", "Account events")}
            {open.length ? <span className="ml-1.5 tabular-nums text-amber-600">{open.length}</span> : null}
          </h3>
          {data.events.length > open.length || settled ? (
            <button
              type="button"
              aria-pressed={settled}
              className={tab(settled) + " ml-auto"}
              onClick={() => showSettled(!settled)}
            >
              {w("包括已恢复和误报", "Include recovered and false alarms")}
            </button>
          ) : null}
        </div>
        {events.length ? (
          <ul className={panel}>
            {events.map((e) => {
              const state = eventState(w, e);
              return (
                <li
                  key={e.id}
                  className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1 px-3 py-2.5 sm:px-4"
                >
                  <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                    <StatusChip tone={state.tone}>{state.text}</StatusChip>
                    {e.supplier ? <Provider id={e.supplier} logoOnly /> : null}
                    <button
                      type="button"
                      className={link}
                      onClick={() => trace({ kind: "account", id: e.pool, name: data.names[e.pool] })}
                    >
                      {nameOf(data.names, e.pool)}
                    </button>
                  </span>
                  {e.dismissedMs ? (
                    <span />
                  ) : (
                    <Button
                      size="sm"
                      className="row-span-2 h-9"
                      variant="outline"
                      onPress={() =>
                        operate({
                          action: "dismiss_account_event",
                          subject: String(e.id),
                          label: w("标为误报", "False alarm"),
                          about: nameOf(data.names, e.pool) + " · " + kindText(w, e.kind),
                          hint: w(
                            "这次事件不再计入统计，账号是否接单不受影响。",
                            "The event no longer counts. Whether the account sells does not change.",
                          ),
                        })
                      }
                    >
                      {w("误报", "Dismiss")}
                    </Button>
                  )}
                  <span className="min-w-0 text-xs text-slate-600 [overflow-wrap:anywhere]">
                    {[
                      whenOf(e.firstMs, locale),
                      state.text === kindText(w, e.kind) ? "" : kindText(w, e.kind),
                      source[e.source] ?? e.source,
                      [e.http, e.code].filter(Boolean).join(" "),
                      e.signals > 1 ? w(`共 ${e.signals} 次`, `${e.signals} times`) : "",
                      e.note,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                  {e.partners.length ? (
                    <span className="col-span-2 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                      <span className="text-slate-600">{w("此前 7 天的用户", "Buyers in the week before")}</span>
                      <Partners
                        rows={e.partners}
                        total={e.attempts}
                        count={e.buyers}
                        names={data.names}
                        suspects={data.suspects}
                        pick={(id) => trace({ kind: "buyer", id, name: data.names[id] })}
                      />
                    </span>
                  ) : null}
                </li>
              );
            })}
          </ul>
        ) : (
          <Empty>{w("最近 30 天没有账号被封或登录失效", "No account was banned or lost its login in 30 days")}</Empty>
        )}
      </section>
      <section aria-labelledby="account-list" className="grid min-w-0 gap-2">
        <Heading
          id="account-list"
          title={w("账号", "Accounts")}
          total={data.accounts.length}
          hint={w("出过事件的在前，其次按用户数", "Accounts with events first, then by buyers")}
        />
        {data.accounts.length ? (
          <ul className={panel}>
            {data.accounts.map((a) => (
              <li
                key={a.id}
                className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-2 px-3 py-2.5 sm:px-4 lg:grid-cols-[17rem_minmax(0,1fr)_auto] lg:items-center"
              >
                <span className="flex min-w-0 items-center gap-2">
                  {a.supplier ? <Provider id={a.supplier} logoOnly /> : null}
                  <span className="grid min-w-0">
                    <button
                      type="button"
                      className={link}
                      title={a.shares.map((id) => nameOf(data.names, id)).join("\n")}
                      onClick={() => trace({ kind: "account", id: a.id, name: data.names[a.id] })}
                    >
                      {nameOf(data.names, a.id)}
                    </button>
                    <span className="truncate text-xs tabular-nums text-slate-600">
                      {a.users} {w("个用户", a.users === 1 ? "buyer" : "buyers")} · {a.attempts}{" "}
                      {w("次请求", a.attempts === 1 ? "request" : "requests")}
                      {a.events ? (
                        <span className="font-medium text-amber-800">
                          {" · "}
                          {a.events} {w("次事件", a.events === 1 ? "event" : "events")}
                        </span>
                      ) : null}
                    </span>
                  </span>
                </span>
                <span className="min-w-0 max-lg:order-1 max-lg:col-span-2">
                  {a.partners.length ? (
                    <Partners
                      rows={a.partners}
                      total={a.attempts}
                      count={a.users}
                      names={data.names}
                      pick={(id) => trace({ kind: "buyer", id, name: data.names[id] })}
                    />
                  ) : (
                    <span className={muted}>{w("这段时间没有请求", "No requests in this period")}</span>
                  )}
                </span>
                <Button size="sm" className="h-9" variant="outline" onPress={() => mark(a)}>
                  {w("标记", "Mark")}
                </Button>
              </li>
            ))}
          </ul>
        ) : (
          <Empty>{w("这段时间没有请求", "No requests in this period")}</Empty>
        )}
      </section>
      {marking ? (
        <MarkDialog
          pool={marking.id}
          name={nameOf(data.names, marking.id)}
          close={() => mark(undefined)}
          done={() => {
            mark(undefined);
            refresh();
          }}
        />
      ) : null}
      {operation ? (
        <OperationDialog
          op={operation}
          close={() => operate(undefined)}
          stale={refresh}
          done={() => {
            operate(undefined);
            refresh();
          }}
        />
      ) : null}
    </>
  );
}

/** For what the upstream never says in a reply, such as a ban by email. */
function MarkDialog({ pool, name, close, done }: { pool: string; name: string; close: () => void; done: () => void }) {
  const w = useWords();
  const [kind, setKind] = React.useState<(typeof KINDS)[number]>("banned");
  const [reason, setReason] = React.useState("");
  const { run, busy, error } = useAction();
  return (
    <Dialog
      title={w("标记账号", "Mark account")}
      subtitle={name}
      dirty={!!reason.trim()}
      close={() => {
        if (!busy) close();
      }}
      footer={
        <Button
          className="h-11"
          variant="primary"
          isDisabled={busy || !reason.trim()}
          onPress={() =>
            run(async () => {
              await api("admin/actions", "POST", {
                action: "mark_account",
                subject: pool,
                kind,
                reason: reason.trim(),
              });
              done();
            })
          }
        >
          {w("保存标记", "Save")}
        </Button>
      }
    >
      <p>
        {w(
          "上游没有在回复里说明时，由你记下。只用于追查，不会暂停接单。",
          "For what the upstream did not say in a reply. It is evidence only and does not stop sales.",
        )}
      </p>
      <span role="group" aria-label={w("情况", "What happened")} className="flex flex-wrap gap-1">
        {KINDS.map((id) => (
          <button
            key={id}
            type="button"
            aria-pressed={id === kind}
            className={tab(id === kind)}
            onClick={() => setKind(id)}
          >
            {kindText(w, id)}
          </button>
        ))}
      </span>
      <textarea
        className={field + " min-h-24 py-2"}
        aria-label={w("说明", "Note")}
        placeholder={w("例如：收到封号邮件", "Such as: received a ban notice")}
        maxLength={160}
        value={reason}
        onChange={(e) => setReason(e.target.value)}
      />
      {error ? <Alert status="danger">{error}</Alert> : null}
    </Dialog>
  );
}
