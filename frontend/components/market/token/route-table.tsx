"use client";
/* The routing table of each model: its Shares in the order that takes new
 * conversations, how each did in the last day, and the order set by hand. The
 * Router owner arranges every Share, a seller only their own. */
import * as React from "react";
import { MotionConfig, motion } from "motion/react";
import { ChevronDown, RotateCcw } from "lucide-react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ModelHubSort, useModelHubSortable } from "@/components/dashboard/model-hub-sort";
import { LOW_QUOTA, Meter } from "@/components/dashboard/model-hub-share-queue";
import type { RentalTone } from "@/components/dashboard/share-market/rental-ui";
import type { AppLocale } from "@/lib/i18n";
import { quotaMeters } from "@/lib/model-routing-view";
import { cn } from "@/lib/utils";
import { api, Empty, heading, modelName, muted, Provider, useData, useWords, type Words } from "./common";
import { apiNames } from "./endpoints";
import { names as labelNames } from "./order-text";
import { priceBadge } from "./pricing";
import { clockOf, Dot, INK, nameOf } from "./route-text";
import { moved, tableOrder, type RouteTable, type RouteTableRow, type RouteTablesData } from "./route-table-model";
import { supplyState } from "./supply-state";

const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const LAYOUT = { layout: { duration: 0.28, ease: [0.16, 1, 0.3, 1] as const } };

type State = { tone: RentalTone; text: string; note?: string };
type Stopped = Pick<RouteTableRow, "state" | "reason" | "detail" | "until">;

function stateOf(w: Words, labels: Record<string, string>, x: Stopped, now: number, locale: string): State {
  const until = x.until && x.until > now ? clockOf(x.until, locale) : "";
  if (x.state === "ready") return { tone: "ok", text: w("可接单", "Ready") };
  if (x.state === "cooldown")
    return {
      tone: "warn",
      text: [w("冷却中", "Resting"), x.reason && (labels[x.reason] ?? x.reason)].filter(Boolean).join(" · "),
      note: until && w(`最早 ${until} 重试`, `Tried again from ${until}`),
    };
  if (x.state === "busy") return { tone: "info", text: w("并发已满", "Full") };
  const { tone, label, fix } = supplyState(w, x.reason ?? "", undefined, x.detail);
  return {
    tone,
    text: label || w("不可用", "Unavailable"),
    note: until ? w(`预计 ${until} 恢复`, `Back around ${until}`) : fix,
  };
}

function RowBody({
  x,
  table,
  name,
  now,
  own,
  handle,
  rank,
  dragging = false,
}: {
  x: RouteTableRow;
  table: RouteTable;
  name: string;
  now: number;
  own: boolean;
  handle?: React.ReactNode;
  rank?: React.ReactNode;
  dragging?: boolean;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const labels = labelNames(w);
  const state = stateOf(w, labels, x, now, locale);
  const meters = quotaMeters(x.quota ?? undefined, locale as AppLocale, now);
  const { count, lastMs, reason } = x.cooldowns;
  const last = lastMs == null ? "" : clockOf(lastMs, locale);
  const why = reason ? (labels[reason] ?? reason) : "";
  return (
    <div
      className={cn(
        "grid min-h-[3.75rem] min-w-0 grid-cols-[auto_auto_minmax(0,1fr)] items-center gap-x-2.5 gap-y-2 rounded-lg border py-2 pl-1 pr-3",
        "@3xl:grid-cols-[auto_auto_minmax(9rem,1.1fr)_minmax(0,1fr)_minmax(9rem,0.9fr)_9.5rem]",
        x.state === "cooldown" || state.tone === "warn"
          ? "border-amber-300 bg-amber-50"
          : state.tone === "danger"
            ? "border-dashed border-rose-300 bg-rose-50/50"
            : x.state === "excluded"
              ? "border-slate-200 bg-slate-50"
              : x.next
                ? "border-sky-300 bg-sky-50/50"
                : "border-slate-200 bg-white",
        dragging && "shadow-xl ring-1 ring-slate-300",
      )}
    >
      {handle ?? <span />}
      {rank ?? <Rank x={x} own={own} total={table.total} />}
      <span className="grid min-w-0 gap-0.5">
        <span className="flex min-w-0 items-center gap-2">
          {x.supplier ? <Provider id={x.supplier} logoOnly /> : null}
          <strong className="min-w-0 truncate font-mono text-[13px] font-medium text-slate-900" title={name}>
            {name}
          </strong>
          {x.next ? (
            <span className="shrink-0 rounded bg-sky-100 px-1.5 text-[11px] font-medium leading-4 text-sky-800">
              {w("下一单", "Next")}
            </span>
          ) : null}
        </span>
        <span className="flex min-w-0 flex-wrap items-center gap-x-2 text-[11px] text-slate-500">
          {x.ppm == null ? null : (
            <span className="shrink-0 font-medium tabular-nums text-slate-700">{priceBadge(x.ppm, w)}</span>
          )}
          {x.account ? (
            <span className="min-w-0 truncate" title={x.account}>
              {x.account}
            </span>
          ) : null}
        </span>
      </span>
      <span className="col-start-3 min-w-0 @3xl:col-auto">
        {meters.length ? (
          <span className="grid min-w-0 grid-cols-[repeat(auto-fit,minmax(5.25rem,1fr))] gap-x-3.5 gap-y-1.5">
            {meters.map((m, i) => (
              <Meter
                key={m.label + i}
                label={m.label}
                remaining={m.remaining}
                low={m.remaining < LOW_QUOTA}
                value={w(`剩 ${m.remaining}%`, `${m.remaining}% left`)}
                title={m.resetsIn ? `${m.label} · ${w(`${m.resetsIn} 后重置`, `resets in ${m.resetsIn}`)}` : m.label}
              />
            ))}
          </span>
        ) : (
          <span className="text-[11px] text-slate-500">{w("没有额度数据", "No quota data")}</span>
        )}
      </span>
      <span className="col-start-3 grid min-w-0 gap-0.5 text-xs @3xl:col-auto">
        <span className={"flex min-w-0 items-center gap-1.5 " + INK[state.tone]}>
          <Dot tone={state.tone} />
          <span className="min-w-0 [overflow-wrap:anywhere]">{state.text}</span>
        </span>
        {state.note ? <span className="text-[11px] text-slate-600">{state.note}</span> : null}
        {x.differ.map((d) => (
          <span key={d.api} className="text-[11px] text-slate-600">
            {apiNames[d.api]}
            {w("：", ": ")}
            {stateOf(w, labels, d, now, locale).text}
          </span>
        ))}
      </span>
      <span className="col-start-3 flex min-w-0 flex-wrap gap-x-3 gap-y-0.5 text-[11px] tabular-nums text-slate-600 @3xl:col-auto @3xl:grid">
        <span>
          {w("成功 ", "OK ")}
          {x.succeeded.toLocaleString()}
          {" · "}
          <span className={x.failed ? "text-rose-700" : undefined}>
            {w("失败 ", "failed ")}
            {x.failed.toLocaleString()}
          </span>
        </span>
        <span
          className={count ? "font-medium text-amber-800" : undefined}
          title={count ? [w("最近一次 ", "Last at ") + last, why].filter(Boolean).join(" · ") : undefined}
        >
          {w(`冷却 ${count} 次`, count === 1 ? "1 cooldown" : `${count} cooldowns`)}
          {last ? <span className="font-normal">{w(` · 最近 ${last}`, ` · last ${last}`)}</span> : null}
        </span>
        <span title={w("账号进行中的请求 / 并发上限", "Requests on the account / its capacity")}>
          {w("并发 ", "Active ")}
          {x.active}
          {x.capacity == null ? "" : " / " + x.capacity}
        </span>
      </span>
    </div>
  );
}

function Rank({ x, own, total }: { x: RouteTableRow; own: boolean; total: number }) {
  const w = useWords();
  return (
    <span className="min-w-7 text-center font-mono text-xs tabular-nums text-slate-600 pointer-coarse:min-w-11">
      <span aria-hidden>{own ? `${x.rank}/${total}` : x.rank}</span>
      <span className="sr-only">{w(`第 ${x.rank}，共 ${total}`, `Position ${x.rank} of ${total}`)}</span>
    </span>
  );
}

function SortableRow({
  index,
  count,
  busy,
  onMove,
  layoutKey,
  ...row
}: {
  index: number;
  count: number;
  busy: boolean;
  onMove: (from: number, to: number) => void;
  layoutKey: string;
} & Parameters<typeof RowBody>[0]) {
  const w = useWords();
  const { name, x, own, table } = row;
  const sort = useModelHubSortable({
    id: x.share,
    index,
    total: count,
    onMove,
    disabled: busy,
    label: w(
      `调整 ${name} 的顺序，可以拖动，也可以按上下方向键`,
      `Reorder ${name}. Drag it, or press the up and down arrow keys.`,
    ),
  });
  const top = w(`把 ${name} 移到最前`, `Move ${name} to the top`);
  return (
    <li {...sort.row} onPointerDown={sort.onPointerDown}>
      <motion.div layout="position" layoutDependency={layoutKey} transition={LAYOUT}>
        <RowBody
          {...row}
          dragging={sort.isDragging}
          handle={sort.handle}
          rank={
            index ? (
              <button
                type="button"
                disabled={busy}
                title={top}
                aria-label={w(`第 ${x.rank}，共 ${table.total}`, `Position ${x.rank} of ${table.total}`) + " · " + top}
                onClick={() => onMove(index, 0)}
                className={cn(
                  "inline-flex h-9 min-w-7 items-center justify-center rounded-md px-1 font-mono text-xs tabular-nums text-slate-600 transition-colors duration-200 hover:bg-slate-100 hover:text-slate-900 disabled:cursor-not-allowed pointer-coarse:h-11 pointer-coarse:min-w-11",
                  focusRing,
                )}
              >
                {own ? `${x.rank}/${table.total}` : x.rank}
              </button>
            ) : (
              <Rank x={x} own={own} total={table.total} />
            )
          }
        />
      </motion.div>
    </li>
  );
}

function ModelTable({
  table,
  names,
  now,
  own,
  open,
  toggle,
  busy,
  save,
}: {
  table: RouteTable;
  names: Record<string, string>;
  now: number;
  own: boolean;
  open: boolean;
  toggle: () => void;
  busy: boolean;
  save: (shares: string[]) => void;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const id = React.useId();
  const { shares, total, ready } = table;
  const ids = shares.map((x) => x.share);
  const label = w(`${modelName(table.model)} 的接单顺序`, `Order of Shares for ${modelName(table.model)}`);
  const fixed = table.bySite || shares.length < 2;
  const row = (x: RouteTableRow) => ({ x, table, name: nameOf(names, x.share), now, own });
  const move = (from: number, to: number) => {
    if (busy || from === to) return false;
    save(moved(ids, from, to));
    return true;
  };
  return (
    <article className="min-w-0 rounded-xl border border-slate-300 bg-white">
      <h4>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={id}
          onClick={toggle}
          className={cn(
            "flex min-h-11 w-full min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 rounded-xl px-4 py-2 text-left transition-colors hover:bg-slate-50",
            focusRing,
          )}
        >
          <span className="min-w-0 truncate text-sm font-semibold text-slate-900" title={table.model}>
            {modelName(table.model)}
          </span>
          {table.manual && !table.bySite ? (
            <span className="shrink-0 rounded bg-sky-100 px-1.5 text-[11px] font-medium leading-5 text-sky-800">
              {w("手动顺序", "Set by hand")}
            </span>
          ) : null}
          <span className="ml-auto flex shrink-0 flex-wrap items-center gap-x-3 text-xs text-slate-600">
            {own ? <span>{w(`你的 ${shares.length} 个`, `${shares.length} yours`)}</span> : null}
            <span className={ready ? undefined : "font-medium text-amber-800"}>
              {ready
                ? w(`${own ? "全市场 " : ""}${ready} / ${total} 个可接单`, `${ready} of ${total} ready`)
                : w("当前无法接单", "Cannot serve now")}
            </span>
            {table.lowestPpm == null ? null : (
              <span className="tabular-nums">
                {w("最低 ", "from ")}
                {priceBadge(table.lowestPpm, w)}
              </span>
            )}
          </span>
          <ChevronDown
            aria-hidden
            className={cn("size-4 shrink-0 text-slate-500 transition-transform", open && "rotate-180")}
          />
        </button>
      </h4>
      {open ? (
        <div id={id} className="grid min-w-0 gap-2 border-t border-slate-200 p-2 sm:p-3">
          {table.bySite ? (
            <p className={muted}>
              {w(
                "站长已设置这个模型的顺序，你自己的顺序暂不生效。",
                "The site owner set the order of this model, so yours has no effect for now.",
              )}
            </p>
          ) : table.manual ? (
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <p className={"min-w-0 flex-1 " + muted}>
                {w("正在按你排的顺序接单。", "New conversations follow your order.")}
              </p>
              <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={() => save([])}>
                <RotateCcw aria-hidden className="size-3.5" />
                {w("恢复自动顺序", "Back to automatic")}
              </Button>
            </div>
          ) : null}
          {fixed ? (
            <ol className="@container grid min-w-0 gap-1.5" aria-label={label}>
              {shares.map((x) => (
                <li key={x.share} className="min-w-0">
                  <RowBody {...row(x)} />
                </li>
              ))}
            </ol>
          ) : (
            <MotionConfig reducedMotion="user">
              <ModelHubSort ids={ids} names={ids.map((s) => nameOf(names, s))} onMove={move} t={t}>
                {(onMove) => (
                  <ol className="@container grid min-w-0 gap-1.5" aria-label={label}>
                    {shares.map((x, i) => (
                      <SortableRow
                        key={x.share}
                        {...row(x)}
                        index={i}
                        count={ids.length}
                        busy={busy}
                        onMove={onMove}
                        layoutKey={ids.join("|")}
                      />
                    ))}
                  </ol>
                )}
              </ModelHubSort>
            </MotionConfig>
          )}
        </div>
      ) : null}
    </article>
  );
}

/** `site`: every Share, for the Router owner. `own`: the seller's Shares. */
export function RouteTables({
  scope,
  version,
  live = true,
}: {
  scope: "site" | "own";
  version: number;
  live?: boolean;
}) {
  const w = useWords();
  const own = scope === "own";
  const path = own ? "me/routing" : "admin/routing";
  const [tick, reload] = React.useReducer((n: number) => n + 1, 0);
  const { data, error } = useData<RouteTablesData>(path, version + tick, live ? 15_000 : 0);
  // The order just set, until the server answers with it.
  const [draft, setDraft] = React.useState<{ model: string; revision: number; shares: string[] }>();
  const [saving, setSaving] = React.useState(false);
  const [failed, fail] = React.useState("");
  const [toggled, setToggled] = React.useState<Record<string, boolean>>({});
  if (error && !data) return <Alert status="danger">{error}</Alert>;
  if (!data) return null;
  const { models, names, nowMs, unlisted } = data;
  if (own && !models.length) return null;
  const save = async (table: RouteTable, shares: string[]) => {
    fail("");
    setSaving(true);
    setDraft({ model: table.model, revision: table.revision, shares });
    try {
      await api(path, "PUT", { model: table.model, revision: table.revision, shares });
    } catch (e) {
      setDraft(undefined);
      fail((e as Error).message);
    } finally {
      setSaving(false);
      reload();
    }
  };
  const count = models.length;
  return (
    <section
      aria-labelledby="tm-routing"
      className={"grid min-w-0 gap-2 " + (own ? "border-t border-slate-200 pt-5" : "")}
    >
      <h3 id="tm-routing" className={cn(heading, own && "flex min-h-9 items-center")}>
        {w("接单顺序", "Order of Shares")}
        {count ? <span className="ml-1.5 tabular-nums text-slate-400">{count}</span> : null}
      </h3>
      <p className={muted}>
        {own
          ? w(
              "新会话从上往下找能接单的 Share。你可以调整自己几个 Share 的先后，不会排到其他卖家前面。成功、失败和冷却是最近 24 小时的次数。",
              "New conversations go to the first Share that can take them. You can order your own Shares, but not ahead of other sellers. Counts cover the last 24 hours.",
            )
          : w(
              "新会话从上往下找能接单的 Share，进行中的会话不变。自动顺序是低价优先，拖动后按你排的顺序，Key 限价仍然有效。同一买家会尽量留在固定的几个账号。成功、失败和冷却是最近 24 小时的次数。",
              "New conversations go to the first Share that can take them. Running ones stay. The automatic order is cheapest first; drag to set your own. Key price caps still apply, and each buyer stays on a few accounts where possible. Counts cover the last 24 hours.",
            )}
      </p>
      {error || failed ? <Alert status="danger">{failed || error}</Alert> : null}
      {models.length ? (
        models.map((table) => (
          <ModelTable
            key={table.model}
            table={draft?.model === table.model && draft.revision === table.revision ? tableOrder(table, draft.shares) : table}
            names={names}
            now={nowMs}
            own={own}
            open={toggled[table.model] ?? count <= 3}
            toggle={() => setToggled((old) => ({ ...old, [table.model]: !(old[table.model] ?? count <= 3) }))}
            busy={saving}
            save={(shares) => void save(table, shares)}
          />
        ))
      ) : (
        <Empty>{w("没有挂售中的 Share", "No Shares are listed")}</Empty>
      )}
      {unlisted?.length ? (
        <p className={muted}>
          {w("没有 Share 挂售：", "No Share is listed for: ")}
          {unlisted.map(modelName).join(w("、", ", "))}
        </p>
      ) : null}
    </section>
  );
}
