"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { Clock3 } from "lucide-react";
import { DetailDisclosure } from "@/components/common/detail-rows";
import { api, field, muted, tab, useWords, type Words } from "./common";
import {
  allDays,
  clock,
  instants,
  minutes,
  night,
  overlaps,
  samePlan,
  tonight,
  wall,
  type Dates,
  type Mode,
  type Plan,
  type Rule,
  type Schedule,
  type ScheduleEdit,
} from "./schedule";

const dayText = (w: Words) => w("一 二 三 四 五 六 日", "Mo Tu We Th Fr Sa Su").split(" ");
const zoneOf = (plan?: Plan | null) => (plan && plan.mode !== "always" ? plan.timeZone : "");
const range = (w: Words, r: Rule) =>
  r.startMinute === 0 && r.endMinute === 1440
    ? w("全天", "All day")
    : clock(r.startMinute) + "–" + (r.endMinute < r.startMinute ? w("次日 ", "next day ") : "") + clock(r.endMinute);
const dateText = (ms: number, zone: string) => wall(ms, zone).replace("T", " ") || new Date(ms).toISOString();
const formatWindow = (ms: number, zone: string) => dateText(ms, zone).slice(5);
export function scheduleText(w: Words, plan: Plan | null) {
  if (!plan) return w("需确认时段", "Review hours");
  if (plan.mode === "always") return w("全天", "All day");
  if (plan.mode === "once")
    return (
      w("仅一次", "Once") + " · " + dateText(plan.startMs, plan.timeZone) + " – " + dateText(plan.endMs, plan.timeZone)
    );
  if (plan.rules.length > 1) return plan.rules.length + w(" 个时段 / 周", " weekly rules");
  const r = plan.rules[0];
  const days =
    r.days.join(",") === "1,2,3,4,5"
      ? w("周一至周五", "Mon–Fri")
      : r.days.length === 7
        ? w("每天", "Daily")
        : r.days.map((d) => dayText(w)[d - 1]).join(" ");
  return days + " " + range(w, r);
}

export function ScheduleLine({ value, listed = false }: { value?: Schedule; listed?: boolean }) {
  const w = useWords();
  if (!value || (value.plan?.mode === "always" && !value.problem && !value.inFlight)) return null;
  const zone = zoneOf(value.plan);
  const next = value.nextTransitionMs;
  return (
    <div className={muted + " grid min-w-0 gap-0.5 break-words rounded-lg bg-slate-50 px-2.5 py-2"}>
      <span className="font-medium text-slate-800">
        <Clock3 aria-hidden className="mr-1 inline size-3.5" />
        {scheduleText(w, value.plan)}
      </span>
      {zone && <span>{zone}</span>}
      {zone && listed && next && !value.problem ? (
        <span>
          {value.open ? w("本次时段至 ", "Window ends ") : w("下次时段 ", "Next window ")}
          {dateText(next, zone)}
        </span>
      ) : null}
      {!!value.inFlight && (
        <span>
          {value.inFlight} {w("笔进行中", "in progress")}
        </span>
      )}
    </div>
  );
}

function deviceZone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch {
    return "";
  }
}
function options() {
  try {
    return Array.from(new Set(["UTC", deviceZone(), ...(Intl.supportedValuesOf?.("timeZone") ?? [])])).filter(Boolean);
  } catch {
    return ["UTC"];
  }
}
const modeOf = (plan?: Plan | null): Mode | undefined =>
  plan?.mode === "weekly" && plan.rules.length === 1 && plan.rules[0].days.length === 7 ? "daily" : plan?.mode;
function resolveDate(v: string, zone: string, selected?: number) {
  const choices = instants(v, zone);
  if (selected != null && wall(selected, zone) === v) return selected;
  return choices.length === 1 ? choices[0] : undefined;
}
function validate(w: Words, mode: Mode, zone: string, rules: Rule[], dates: Dates): Plan | string {
  if (mode === "always") return { mode };
  if (!zone || !wall(0, zone)) return w("请选择有效的时区。", "Choose a valid time zone.");
  if (mode === "once") {
    const startMs = resolveDate(dates.start, zone, dates.startMs);
    const endMs = resolveDate(dates.end, zone, dates.endMs);
    if (startMs == null || endMs == null)
      return w(
        "请检查日期。夏令时跳过的时间不可用，重复时间需选定偏移。",
        "Check both dates. Skipped times are invalid and repeated times need an offset.",
      );
    if (startMs >= endMs) return w("结束时间须晚于开始时间。", "End must be after start.");
    return { mode, timeZone: zone, startMs, endMs };
  }
  for (const r of rules) {
    if (!r.days.length) return w("每个时段至少选择一天。", "Select at least one start day.");
    if (r.startMinute < 0 || r.endMinute < 0 || r.startMinute === r.endMinute)
      return w("请填写不同的起止时间，整天请选「全天」。", "Choose different start and end times or select All day.");
  }
  if (overlaps(rules)) return w("有时段重叠，请检查跨天部分。", "Overlapping hours. Check overnight intervals.");
  return { mode: "weekly", timeZone: zone, rules };
}

export function useSchedule(
  shareId: string,
  saved: Schedule | undefined,
  now: number,
  expiresAt?: number | null,
  enabled = true,
  shareExpiresAtMs?: number,
) {
  const w = useWords();
  const [base] = React.useState(saved);
  const plan = base?.plan;
  const [mode, setMode] = React.useState<Mode | undefined>(() => modeOf(plan));
  const [zone, setZone] = React.useState(() => zoneOf(plan) || deviceZone());
  const [rules, setRules] = React.useState<Rule[]>(() => (plan?.mode === "weekly" ? plan.rules : [night()]));
  const [dates, setDates] = React.useState<Dates>(() =>
    plan?.mode === "once"
      ? { start: wall(plan.startMs, zone), end: wall(plan.endMs, zone), startMs: plan.startMs, endMs: plan.endMs }
      : tonight(now, zone),
  );
  const draft = mode
    ? validate(w, mode, zone, rules, dates)
    : w("请明确选择接单时段。", "Choose selling hours to confirm.");
  const error = typeof draft === "string" ? draft : "";
  const edit: ScheduleEdit | undefined =
    base && typeof draft !== "string" ? { plan: draft, expectedScheduleRevision: base.scheduleRevision } : undefined;
  const changed = !!edit && (base?.problem === "schedule_unconfirmed" || !samePlan(plan, edit.plan));
  const request =
    enabled && edit && edit.plan.mode !== "always"
      ? JSON.stringify({ plan: edit.plan, expiresAt: expiresAt ?? null, shareExpiresAtMs })
      : "";
  const [result, setResult] = React.useState<{ key: string; view?: Schedule; failed?: boolean }>();
  const [version, retry] = React.useReducer((n) => n + 1, 0);
  React.useEffect(() => {
    if (!request) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      void api<Schedule>(
        "me/supply/" + encodeURIComponent(shareId) + "/schedule/preview",
        "POST",
        JSON.parse(request),
        controller.signal,
      )
        .then((view) => {
          if (!controller.signal.aborted) setResult({ key: request, view });
        })
        .catch(() => {
          if (!controller.signal.aborted) setResult({ key: request, failed: true });
        });
    }, 180);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [request, shareId, version]);
  const preview = result?.key === request ? result.view : undefined;
  React.useEffect(() => {
    if (!preview?.serverNowMs || !preview.nextTransitionMs) return;
    const delay = preview.nextTransitionMs - preview.serverNowMs;
    const timer = delay > 0 && delay <= 2147483000 ? setTimeout(retry, delay + 50) : undefined;
    const visible = () => {
      if (!document.hidden) retry();
    };
    document.addEventListener("visibilitychange", visible);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [preview]);
  const failed = result?.key === request && result.failed;
  const valid = !!base && !!edit && (!request || !!preview?.windows?.length);
  return {
    base,
    edit,
    mode,
    zone,
    rules,
    dates,
    setMode,
    setZone,
    setRules,
    setDates,
    changed,
    error,
    preview,
    failed,
    retry,
    valid,
    now: preview?.serverNowMs ?? now,
  };
}
type Model = ReturnType<typeof useSchedule>;

function OneDate({ draft, side }: { draft: Model; side: "start" | "end" }) {
  const w = useWords();
  const { dates, setDates, zone } = draft;
  const fieldName = side === "start" ? "startMs" : "endMs";
  const choices = instants(dates[side], zone);
  const selected = choices.find((t) => t === dates[fieldName]);
  return (
    <div className="grid min-w-0 gap-1">
      <label className="grid min-w-0 gap-1">
        {side === "start" ? w("开始", "Start") : w("结束", "End")}
        <input
          type="datetime-local"
          className={field + " w-full"}
          value={dates[side]}
          onChange={(e) => setDates({ ...dates, [side]: e.target.value, [fieldName]: undefined })}
        />
      </label>
      {choices.length > 1 && (
        <select
          className={field + " w-full"}
          aria-label={side === "start" ? w("开始偏移", "Start offset") : w("结束偏移", "End offset")}
          value={selected ?? ""}
          onChange={(e) => setDates({ ...dates, [fieldName]: Number(e.target.value) })}
        >
          <option value="" disabled>
            {w("请选择", "Choose")}
          </option>
          {choices.map((t) => (
            <option key={t} value={t}>
              {new Date(t).toISOString().slice(11, 16)} UTC
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

function WeekRule({ draft, rule: r, index }: { draft: Model; rule: Rule; index: number }) {
  const w = useWords();
  const { rules, setRules, mode } = draft;
  const set = (update: Partial<Rule>) => setRules(rules.map((row, i) => (i === index ? { ...r, ...update } : row)));
  const allDay = r.startMinute === 0 && r.endMinute === 1440;
  return (
    <fieldset className="grid min-w-0 gap-2 rounded-lg border border-slate-300 p-2">
      {mode === "weekly" && (
        <div role="group" aria-label={w("开始日", "Start days")} className="grid grid-cols-7 gap-1">
          {dayText(w).map((text, i) => {
            const day = i + 1;
            const on = r.days.includes(day);
            return (
              <button
                key={day}
                type="button"
                aria-pressed={on}
                className={tab(on) + " justify-center !px-0"}
                onClick={() => set({ days: on ? r.days.filter((d) => d !== day) : [...r.days, day].sort() })}
              >
                {text}
              </button>
            );
          })}
        </div>
      )}
      {!allDay && (
        <div className="grid min-w-0 grid-cols-2 gap-2">
          {(["startMinute", "endMinute"] as const).map((k) => (
            <label className="grid min-w-0 gap-1" key={k}>
              {k === "startMinute"
                ? w("开始", "Start")
                : r.endMinute < r.startMinute
                  ? w("结束 · 次日", "End · next day")
                  : w("结束", "End")}
              <input
                className={field + " w-full px-1.5"}
                type="time"
                value={clock(r[k] % 1440)}
                onChange={(e) => set({ [k]: minutes(e.target.value) })}
              />
            </label>
          ))}
        </div>
      )}
      {mode === "weekly" && (
        <div className="flex flex-wrap items-center justify-between gap-1">
          <label className="flex min-h-9 items-center gap-1.5">
            <input
              type="checkbox"
              checked={allDay}
              onChange={(e) => set(e.target.checked ? { startMinute: 0, endMinute: 1440 } : night(r.days))}
            />
            {w("全天", "All day")}
          </label>
          {rules.length > 1 && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="h-9"
              onPress={() => setRules(rules.filter((_, i) => i !== index))}
            >
              {w("移除时段", "Remove")}
            </Button>
          )}
        </div>
      )}
    </fieldset>
  );
}

/** The hours in one line, with the editor behind it. */
export function ScheduleRow({ draft: d, group }: { draft: Model; group: string }) {
  const w = useWords();
  const { base, mode, edit, preview } = d;
  const unconfirmed = base?.problem === "schedule_unconfirmed";
  // Hours the seller still has to settle are open from the start.
  const [open] = React.useState(!base || !mode || unconfirmed);
  const wrong = (text: string) => <span className="text-rose-800">{text}</span>;
  return (
    <DetailDisclosure
      group={group}
      initiallyOpen={open}
      icon={Clock3}
      title={
        mode === "always"
          ? w("全天接单", "Orders at any time")
          : w("接单时段 ", "Hours: ") + (edit ? scheduleText(w, edit.plan) : "—")
      }
      hint={
        !base
          ? wrong(w("未能读取接单时段", "Hours could not be loaded"))
          : d.error
            ? wrong(w("时段填写有误", "Check the hours"))
            : mode === "always"
              ? w("下架前一直接单，可改为只在指定时段", "Until the listing ends. You can limit it to certain hours")
              : d.failed
                ? wrong(w("无法核对时段", "Hours could not be checked"))
                : !preview
                  ? w("正在核对时段…", "Checking hours…")
                  : !preview.windows.length
                    ? wrong(w("自动下架前没有可用时段", "No window before the listing ends"))
                    : (preview.open ? w("当前在时段内", "Within hours now") : w("当前在时段外", "Outside hours now")) +
                      " · " +
                      d.zone
      }
    >
      <ScheduleEditor draft={d} />
    </DetailDisclosure>
  );
}

function ScheduleEditor({ draft: d }: { draft: Model }) {
  const w = useWords();
  const id = React.useId();
  const { base, mode, zone, rules, preview, now } = d;
  const zones = React.useMemo(options, []);
  const select = (m: Mode) => {
    if (m === "daily")
      d.setRules([
        rules[0].startMinute === 0 && rules[0].endMinute === 1440 ? night() : { ...rules[0], days: allDays },
      ]);
    if (m === "weekly" && mode !== "daily" && mode !== "weekly") d.setRules([night([1, 2, 3, 4, 5])]);
    d.setMode(m);
  };
  const once = (remaining = false) => {
    d.setMode("once");
    d.setDates(tonight(now, zone, remaining));
  };
  const restore = (plan: Plan) => {
    d.setMode(modeOf(plan));
    if (plan.mode !== "always") d.setZone(plan.timeZone);
    if (plan.mode === "weekly") d.setRules(plan.rules);
    if (plan.mode === "once")
      d.setDates({
        start: wall(plan.startMs, plan.timeZone),
        end: wall(plan.endMs, plan.timeZone),
        startMs: plan.startMs,
        endMs: plan.endMs,
      });
  };
  const time = wall(now, zone).slice(11);
  if (!base)
    return (
      <p role="alert" className="text-xs text-amber-800">
        {w(
          "未能读取接单时段，请刷新并确认 Router 已升级。",
          "Cannot load hours. Refresh and check the Router version.",
        )}
      </p>
    );
  return (
    <div className="grid min-w-0 gap-2 text-xs leading-5 text-slate-700">
      <div className="flex flex-wrap items-center justify-between gap-1 empty:hidden">
        {base.previousPlan && (
          <button type="button" className="min-h-9 text-sky-800 underline" onClick={() => restore(base.previousPlan!)}>
            {w("填入上次生效的时段", "Load last confirmed hours")}
          </button>
        )}
        {mode === "always" && (
          <button
            type="button"
            className="min-h-9 text-sky-800 underline"
            onClick={() => {
              d.setRules([night()]);
              d.setMode("daily");
            }}
          >
            {w("每天夜间", "Every night")} 22:00–08:00
          </button>
        )}
      </div>
      {base.problem === "schedule_unconfirmed" && (
        <p className="text-amber-800">
          {w(
            "上次设置尚未生效。请核对时段并保存，确认前暂停接单。",
            "The last edit was not confirmed. Review and save the hours to resume.",
          )}
        </p>
      )}
      {mode === "always" && base.plan?.mode !== "always" && (
        <p className="text-amber-800">
          {w("保存后不再限制时段，下架前全天接单。", "Saving allows orders at any time until the listing ends.")}
        </p>
      )}
      <div role="group" aria-label={w("接单时段", "Selling hours")} className="flex flex-wrap gap-1">
        {(["always", "daily", "weekly", "once"] as const).map((m, i) => (
          <button
            key={m}
            type="button"
            aria-pressed={mode === m}
            className={tab(mode === m) + " grow justify-center !px-2"}
            onClick={() => select(m)}
          >
            {[w("全天", "All day"), w("每天", "Daily"), w("按星期", "Weekly"), w("仅一次", "Once")][i]}
          </button>
        ))}
      </div>
      {mode && mode !== "always" && (
        <>
          <label className="grid min-w-0 gap-1">
            {w("时区", "Time zone")}
            <input
              type="search"
              list={id}
              className={field + " w-full"}
              value={zone}
              onChange={(e) => {
                d.setZone(e.target.value);
                d.setDates({ ...d.dates, startMs: undefined, endMs: undefined });
              }}
            />
            <datalist id={id}>
              {zones.map((z) => (
                <option key={z} value={z} />
              ))}
            </datalist>
          </label>
          <div className="flex flex-wrap items-center gap-x-3 text-sky-800">
            <button
              type="button"
              className="min-h-9 underline"
              onClick={() => {
                d.setMode("daily");
                d.setRules([night()]);
              }}
            >
              {w("每天夜间", "Every night")}
            </button>
            <button
              type="button"
              className="min-h-9 underline"
              onClick={() => {
                d.setMode("weekly");
                d.setRules([night([1, 2, 3, 4, 5])]);
              }}
            >
              {w("工作日夜间", "Weeknights")}
            </button>
            <button type="button" className="min-h-9 underline" onClick={() => once()}>
              {w("仅今晚", "Tonight")}
            </button>
            {time && time < "08:00" && (
              <button type="button" className="min-h-9 underline" onClick={() => once(true)}>
                {w("现在至今天 08:00", "Now until 08:00")}
              </button>
            )}
          </div>
          {mode === "once" ? (
            <div className="grid min-w-0 gap-2 [grid-template-columns:repeat(auto-fit,minmax(min(100%,12rem),1fr))]">
              <OneDate draft={d} side="start" />
              <OneDate draft={d} side="end" />
            </div>
          ) : (
            <>
              {mode === "weekly" && (
                <p>
                  {w(
                    "勾选开始日。周五夜间可延续到周六早上。",
                    "Select start days. Friday night can run into Saturday.",
                  )}
                </p>
              )}
              {rules.map((r, i) => (
                <WeekRule draft={d} key={i} index={i} rule={r} />
              ))}
              {mode === "weekly" && rules.length < 14 && (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="h-9"
                  onPress={() => d.setRules([...rules, { days: [], startMinute: 720, endMinute: 840 }])}
                >
                  {w("添加时段", "Add hours")}
                </Button>
              )}
            </>
          )}
          {!d.error && (
            <div role="status" className="grid min-w-0 gap-0.5 rounded-lg bg-slate-50 p-2.5 tabular-nums">
              {d.failed ? (
                <button type="button" className="text-rose-700 underline" onClick={d.retry}>
                  {w("无法预览，请重试", "Preview failed. Retry")}
                </button>
              ) : !preview ? (
                w("正在核对时段…", "Checking hours…")
              ) : (
                <>
                  {preview.expiresAt && (
                    <span>
                      {w("自动停止 ", "Stops at ")}
                      {dateText(preview.expiresAt, zone)}
                    </span>
                  )}
                  {preview.windows.map((row) => (
                    <span key={row.startMs}>
                      {row.startMs ? formatWindow(row.startMs, zone) : w("全天", "Always")} –{" "}
                      {row.endMs ? formatWindow(row.endMs, zone) : w("不限", "No end")}
                      {row.clipped ? w(" · 已截短", " · clipped") : ""}
                    </span>
                  ))}
                  {!preview.windows.length ? (
                    <p className="text-rose-700">
                      {w(
                        "自动下架前没有可用时段，请调整时段或下架时间。",
                        "No window before the listing ends. Change the hours or the end.",
                      )}
                    </p>
                  ) : (
                    mode !== "once" &&
                    preview.windows.length === 1 &&
                    preview.windows[0].startMs > 0 && (
                      <p className="text-amber-800">
                        {w("自动下架前只有 1 个时段，之后不再接单。", "The listing ends after this one window.")}
                      </p>
                    )
                  )}
                </>
              )}
            </div>
          )}
          <p className={muted}>
            {w(
              "仅限制市场新请求。进行中的请求会继续，夜间消耗也计入账号额度。可设置额度上限，为白天留出余量。",
              "Only new market requests are limited. Running requests finish. Set a cap to leave quota for daytime use.",
            )}
          </p>
        </>
      )}
      {d.error && (
        <p role="alert" className="text-rose-700">
          {d.error}
        </p>
      )}
      {!!base.siblings?.length && (
        <p className="text-amber-800">
          {w("同一账号还有其他 Share 挂售，时段各自独立。", "Other listings on this account have separate hours.")}{" "}
          {base.siblings.map((id, i) => (
            <a
              key={id}
              className="underline"
              href={"/token-market/?view=selling&share=" + encodeURIComponent(id)}
              target="_blank"
              rel="noreferrer"
            >
              {w("查看", "Check")} {i + 1}{" "}
            </a>
          ))}
        </p>
      )}
    </div>
  );
}
