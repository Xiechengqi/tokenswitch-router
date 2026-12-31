"use client";
/* The routing table of each model: its Shares in the order that takes new
 * conversations, how each did in the last day, and the order set by hand. The
 * Router owner arranges every Share here. A seller arranges and manages their
 * own ones in selling-table.tsx, built from the same parts. */
import * as React from "react";
import { MotionConfig, motion } from "motion/react";
import { ChevronLeft, RotateCcw } from "lucide-react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ModelHubSort, useModelHubSortable } from "@/components/dashboard/model-hub-sort";
import { LOW_QUOTA, Meter } from "@/components/dashboard/model-hub-share-queue";
import type { RentalTone } from "@/components/dashboard/share-market/rental-ui";
import type { AppLocale } from "@/lib/i18n";
import { quotaMeters } from "@/lib/model-routing-view";
import { cn } from "@/lib/utils";
import { api, Empty, heading, modelName, muted, Provider, TrialGiven, useData, useWords, type Words } from "./common";
import { apiNames } from "./endpoints";
import { names as labelNames } from "./order-text";
import { actualText } from "../actual-price";
import { priceBadge } from "./pricing";
import { clockOf, Dot, INK, nameOf } from "./route-text";
import {
  cooldownsOf,
  modelStatus,
  moved,
  tableOrder,
  type RouteTable,
  type RouteTableRow,
  type RouteTablesData,
} from "./route-table-model";
import { supplyState } from "./supply-state";

export const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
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

/** The edge and fill of one Share, by what it is doing. */
export const cardClass = (tone: RentalTone, off = false, next = false) =>
  cn(
    "min-w-0 rounded-lg border",
    tone === "warn"
      ? "border-amber-300 bg-amber-50"
      : tone === "danger"
        ? "border-dashed border-rose-300 bg-rose-50/50"
        : off
          ? "border-slate-200 bg-slate-50"
          : next
            ? "border-sky-300 bg-sky-50/50"
            : "border-slate-200 bg-white",
  );

/** What a seller sees and does on top of the plain row. */
export type RowExtra = {
  title?: React.ReactNode;
  price?: string;
  /** Beside the price. */
  mark?: React.ReactNode;
  children?: React.ReactNode;
};

function RowBody({
  x,
  table,
  name,
  now,
  own,
  handle,
  rank,
  dragging = false,
  title,
  price,
  mark,
  children,
}: RowExtra & {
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
        cardClass(state.tone, x.state === "excluded", x.next),
        dragging && "shadow-xl ring-1 ring-slate-300",
      )}
    >
      <div className="grid min-h-[3.75rem] min-w-0 grid-cols-[auto_auto_minmax(0,1fr)] items-center gap-x-2.5 gap-y-2 py-2 pl-1 pr-3 @3xl:grid-cols-[auto_auto_minmax(11rem,1.6fr)_minmax(0,1fr)_minmax(8rem,0.9fr)_9.5rem]">
        {handle ?? <span />}
        {rank ?? <Rank x={x} own={own} total={table.total} />}
        <span className="grid min-w-0 gap-0.5">
          <span className="flex min-w-0 items-center gap-2">
            {title ?? (
              <>
                {x.supplier ? <Provider id={x.supplier} logoOnly /> : null}
                <strong className="min-w-0 truncate font-mono text-[13px] font-medium text-slate-900" title={name}>
                  {name}
                </strong>
              </>
            )}
            {x.next ? (
              <span className="shrink-0 rounded bg-sky-100 px-1.5 text-[11px] font-medium leading-4 text-sky-800">
                {w("下一单", "Next")}
              </span>
            ) : null}
          </span>
          <TrialGiven units={x.trialTodayUnits} />
          <span className="flex min-w-0 flex-wrap items-center gap-x-2 text-[11px] text-slate-500">
            {price || x.ppm != null ? (
              <span className="min-w-0 font-medium tabular-nums text-slate-700">{price || priceBadge(x.ppm!, w)}</span>
            ) : null}
            {x.ppm != null && x.burnMilli != null ? (
              <span className="min-w-0 font-medium tabular-nums text-amber-800">{actualText(x.ppm, x.burnMilli, w)}</span>
            ) : null}
            {x.account ? (
              <span className="min-w-0 truncate" title={x.account}>
                {x.account}
              </span>
            ) : null}
            {mark}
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
          {/* The seller's part below says what to do. */}
          {state.note && !(children && x.state === "excluded" && !(x.until && x.until > now)) ? (
            <span className="text-[11px] text-slate-600">{state.note}</span>
          ) : null}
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
      {children}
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

/** One line on the left. */
export function SideButton({
  on,
  tone,
  title,
  full,
  text,
  onClick,
  children,
}: {
  on: boolean;
  tone: RentalTone;
  title: string;
  full?: string;
  text: string;
  onClick: () => void;
  /** Counts, on the right. */
  children?: React.ReactNode;
}) {
  return (
    <li className="min-w-0">
      <button
        type="button"
        aria-current={on || undefined}
        onClick={onClick}
        className={cn(
          "grid min-h-14 w-full grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors duration-200 max-md:min-h-16 motion-reduce:transition-none",
          focusRing,
          on ? "bg-sky-100 text-sky-800" : "bg-white text-slate-900 hover:bg-slate-50",
        )}
      >
        <Dot tone={tone} />
        <span className="grid min-w-0">
          <span className="truncate text-[13px] font-semibold" title={full}>
            {title}
          </span>
          <span
            title={text}
            className={cn(
              "truncate text-xs",
              tone !== "ok" && tone !== "idle" ? INK[tone] : on ? "text-sky-800" : "text-slate-600",
            )}
          >
            {text}
          </span>
        </span>
        <span
          className={cn(
            "grid justify-items-end gap-0.5 whitespace-nowrap text-[11px] tabular-nums",
            on ? "text-sky-800" : "text-slate-600",
          )}
        >
          {children}
        </span>
      </button>
    </li>
  );
}

/** A model with what happens to its next conversation. */
export function ModelButton({
  table,
  names,
  now,
  own,
  on,
  onClick,
  children,
}: {
  table: RouteTable;
  names: Record<string, string>;
  now: number;
  own: boolean;
  on: boolean;
  onClick: () => void;
  children?: React.ReactNode;
}) {
  const w = useWords();
  const { locale } = useLocaleText();
  const labels = labelNames(w);
  const line = (): { tone: RentalTone; text: string } => {
    const status = modelStatus(table, own, now);
    if (status.kind === "next")
      return { tone: "ok", text: w("下一单 ", "Next: ") + nameOf(names, status.row.share) };
    if (status.kind === "place")
      return { tone: "ok", text: w(`你排第 ${status.row.rank}`, `You are number ${status.row.rank}`) };
    const { row, back, all } = status;
    const why = row ? stateOf(w, labels, row, now, locale).text : "";
    const until = row?.until && row.until > now ? clockOf(row.until, locale) : "";
    return {
      tone: back || !all ? "warn" : "danger",
      text: until ? w(`预计 ${until} 恢复 · `, `Back around ${until} · `) + why : why,
    };
  };
  const cooldowns = cooldownsOf(table);
  return (
    <SideButton on={on} {...line()} title={modelName(table.model)} full={table.model} onClick={onClick}>
      <span title={w("可接单的 Share / 全部", "Shares ready / all")}>
        <span className="sr-only">{w("可接单 ", "Ready ")}</span>
        {table.ready} / {table.total}
      </span>
      {cooldowns ? (
        <span
          className="font-medium text-amber-800"
          title={w("最近 24 小时的冷却次数", "Cooldowns in the last 24 hours")}
        >
          {w(`冷却 ${cooldowns}`, cooldowns === 1 ? "1 cooldown" : `${cooldowns} cooldowns`)}
        </span>
      ) : null}
      {children}
    </SideButton>
  );
}

/** The name on the right side, with the way back to the list on a phone. */
export function PaneHeader({
  title,
  full,
  badge,
  back,
  action,
  children,
}: {
  title: string;
  full?: string;
  badge?: string;
  back?: () => void;
  action?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const w = useWords();
  return (
    <header className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
      {back ? (
        <button
          type="button"
          onClick={back}
          aria-label={w("返回模型列表", "Back to the models")}
          className={cn(
            "inline-flex size-11 shrink-0 items-center justify-center rounded-lg text-slate-600 hover:bg-slate-100 md:hidden",
            focusRing,
          )}
        >
          <ChevronLeft className="size-5" aria-hidden />
        </button>
      ) : null}
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 items-center gap-2">
          <h4
            className="min-w-0 truncate text-lg font-semibold leading-snug tracking-[-0.01em] text-slate-900"
            title={full}
          >
            {title}
          </h4>
          {badge ? (
            <span className="shrink-0 rounded bg-sky-100 px-1.5 text-[11px] font-medium leading-5 text-sky-800">
              {badge}
            </span>
          ) : null}
        </div>
        <p className="flex min-w-0 flex-wrap gap-x-3 text-[13px] leading-5 text-slate-600">{children}</p>
      </div>
      {action}
    </header>
  );
}

/** The list on the left and what is picked on the right. A phone shows one of them. */
export function Split({
  aside,
  detail,
  children,
}: {
  /** Nothing when there is only one thing to pick. */
  aside?: React.ReactNode;
  detail: boolean;
  children: React.ReactNode;
}) {
  const w = useWords();
  return (
    <div
      className={cn(
        "grid min-w-0 rounded-xl border border-slate-200 bg-white shadow-sm",
        aside && "md:grid-cols-[17rem_minmax(0,1fr)] xl:grid-cols-[19rem_minmax(0,1fr)]",
      )}
    >
      {aside ? (
        <div
          className={cn(
            "min-w-0 border-slate-200 md:max-h-[42rem] md:overflow-y-auto md:border-r",
            detail && "max-md:hidden",
          )}
        >
          <nav aria-label={w("模型", "Models")} className="grid min-w-0 content-start gap-0.5 p-2.5">
            {aside}
          </nav>
        </div>
      ) : null}
      <div className={cn("min-w-0 p-5 max-sm:p-3.5", aside && !detail && "max-md:hidden")}>{children}</div>
    </div>
  );
}

/** Right side: the Shares of one model, in order. */
export function ModelTable({
  table,
  names,
  now,
  own,
  back,
  busy,
  save,
  extra,
}: {
  table: RouteTable;
  names: Record<string, string>;
  now: number;
  own: boolean;
  /** Back to the list, on a phone. */
  back?: () => void;
  busy: boolean;
  save: (shares: string[]) => void;
  extra?: (x: RouteTableRow) => RowExtra | undefined;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const { shares, total, ready } = table;
  const ids = shares.map((x) => x.share);
  const label = w(`${modelName(table.model)} 的接单顺序`, `Order of Shares for ${modelName(table.model)}`);
  const fixed = table.bySite || shares.length < 2;
  const row = (x: RouteTableRow) => ({ x, table, name: nameOf(names, x.share), now, own, ...extra?.(x) });
  const move = (from: number, to: number) => {
    if (busy || from === to) return false;
    save(moved(ids, from, to));
    return true;
  };
  return (
    <div className="grid min-w-0 content-start gap-3">
      <PaneHeader
        title={modelName(table.model)}
        full={table.model}
        badge={table.manual && !table.bySite ? w("手动顺序", "Set by hand") : undefined}
        back={back}
        action={
          table.manual && !table.bySite ? (
            <Button
              size="sm"
              variant="outline"
              className="h-9 shrink-0 pointer-coarse:h-11"
              isDisabled={busy}
              onPress={() => save([])}
            >
              <RotateCcw aria-hidden className="size-3.5" />
              {w("恢复自动顺序", "Back to automatic")}
            </Button>
          ) : null
        }
      >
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
      </PaneHeader>
      {table.bySite ? (
        <p className={muted}>
          {w(
            "站长已设置这个模型的顺序，你自己的顺序暂不生效。",
            "The site owner set the order of this model, so yours has no effect for now.",
          )}
        </p>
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
  );
}

const PICKED_KEY = "tokenswitch_token_market_route_model_v1_";

/** The model this browser looked at last. */
export function usePicked(scope: string) {
  const [picked, setPicked] = React.useState(() => {
    try {
      return window.localStorage.getItem(PICKED_KEY + scope) ?? "";
    } catch {
      return ""; // Storage can be blocked. The first model opens then.
    }
  });
  const pick = (model: string) => {
    setPicked(model);
    try {
      window.localStorage.setItem(PICKED_KEY + scope, model);
    } catch {
      // Kept for this visit only.
    }
  };
  return [picked, pick] as const;
}

/** The tables of all models, and how to save the order of one. */
export function useRoutes(path: string | null, version: number, live = true) {
  const [tick, reload] = React.useReducer((n: number) => n + 1, 0);
  const { data, error } = useData<RouteTablesData>(path, version + tick, live ? 15_000 : 0);
  // The order just set, until the server answers with it.
  const [draft, setDraft] = React.useState<{ model: string; revision: number; shares: string[] }>();
  const [saving, setSaving] = React.useState(false);
  const [failed, fail] = React.useState("");
  const models = (data?.models ?? []).map((table) =>
    draft?.model === table.model && draft.revision === table.revision ? tableOrder(table, draft.shares) : table,
  );
  const save = async (table: RouteTable, shares: string[]) => {
    if (!path) return;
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
  return { data, models, error: failed || error, saving, save };
}

/** Every Share of the market, for the Router owner. A seller has `SellingTable`. */
export function RouteTables({ version, live = true }: { version: number; live?: boolean }) {
  const w = useWords();
  const { data, models, error, saving, save } = useRoutes("admin/routing", version, live);
  const [picked, pick] = usePicked("site");
  // A phone shows either the models or the Shares of one.
  const [detail, setDetail] = React.useState(false);
  if (!data) return error ? <Alert status="danger">{error}</Alert> : null;
  const { names, nowMs, unlisted = [] } = data;
  const count = models.length;
  const shown = models.find((x) => x.model === picked) ?? models[0];
  const aside = count + unlisted.length > 1;
  return (
    <section aria-labelledby="tm-routing" className="grid min-w-0 gap-2">
      <h3 id="tm-routing" className={heading}>
        {w("Share 路由表", "Share routing")}
        {count ? <span className="ml-1.5 tabular-nums text-slate-400">{count}</span> : null}
      </h3>
      <p className={muted}>
        {w(
          "新会话从上往下找能接单的 Share，进行中的会话不变。自动顺序是低价优先，拖动后按你排的顺序，Key 限价仍然有效。同一买家会尽量留在固定的几个账号。成功、失败和冷却是最近 24 小时的次数。",
          "New conversations go to the first Share that can take them. Running ones stay. The automatic order is cheapest first; drag to set your own. Key price caps still apply, and each buyer stays on a few accounts where possible. Counts cover the last 24 hours.",
        )}
      </p>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {shown ? (
        <Split
          detail={detail}
          aside={
            aside ? (
              <>
                <ul className="grid min-w-0 gap-0.5">
                  {models.map((table) => (
                    <ModelButton
                      key={table.model}
                      table={table}
                      names={names}
                      now={nowMs}
                      own={false}
                      on={table.model === shown.model}
                      onClick={() => {
                        pick(table.model);
                        setDetail(true);
                      }}
                    />
                  ))}
                </ul>
                {unlisted.length ? (
                  <>
                    <h4 className={cn(heading, "px-2.5 pb-1 pt-3")}>
                      {w("没有 Share 挂售", "No Share listed")}
                      <span className="ml-1.5 tabular-nums text-slate-400">{unlisted.length}</span>
                    </h4>
                    <ul className="grid min-w-0 gap-1 px-2.5 pb-1 text-xs text-slate-600">
                      {unlisted.map((model) => (
                        <li key={model} className="truncate" title={model}>
                          {modelName(model)}
                        </li>
                      ))}
                    </ul>
                  </>
                ) : null}
              </>
            ) : undefined
          }
        >
          <ModelTable
            key={shown.model}
            table={shown}
            names={names}
            now={nowMs}
            own={false}
            back={aside ? () => setDetail(false) : undefined}
            busy={saving}
            save={(shares) => void save(shown, shares)}
          />
        </Split>
      ) : (
        <Empty>{w("没有挂售中的 Share", "No Shares are listed")}</Empty>
      )}
    </section>
  );
}
