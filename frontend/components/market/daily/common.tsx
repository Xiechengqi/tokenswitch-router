"use client";

import * as React from "react";
import { Check, Minus, Plus } from "lucide-react";
import { VerificationBadge } from "@/components/common/market-verification";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { useWords, type TokenPause } from "@/components/market/token/common";
import { priceParts, type Burn } from "../actual-price";
import { PriceParts } from "../usage-comparison";
import { discountText } from "./share";
import { InterruptionTag, Tag } from "./tag";
import { ApiError, parseJson } from "@/lib/api";
import { authFetch, readAuthState } from "@/lib/auth";
import { cn } from "@/lib/utils";
import { modelName } from "@/components/market/token/model-groups";
import { explain, uptimeText } from "./messages";
import { hoursFor, type UsualState } from "./guidance";
import { percent, planName, STEP, type Hourly, type Item, type Offered, type Policy, type Subscription, type Words } from "./model";

export { discountText, useWords };
export { InterruptionTag, Tag };
/** The checkout receipt and subscription list share the buyer's live quota snapshot. */
export const DailyBuyer = React.createContext<{ rentalsPaused?: boolean; tokenPaused?: TokenPause | null; items?: Subscription[]; policy?: Policy; usual?: UsualState; hourly?: Hourly[] }>({});
export const loginRequested = () => window.dispatchEvent(new Event("router-open-login"));

export async function daily<T>(path: string, method = "GET", data?: unknown, signal?: AbortSignal) {
  return parseJson<T>(
    await authFetch(
      path.startsWith("admin") ? "/v1/admin/share-daily" + path.slice(5) : "/v1/share-daily/" + path,
      {
        method,
        signal,
        cache: "no-store",
        ...(data === undefined ? {} : { headers: { "content-type": "application/json" }, body: JSON.stringify(data) }),
      },
      readAuthState(),
    ),
  );
}

/** Access errors normally clear the last answer. Account-keyed summaries
 * can keep it until the login context changes. */
export function useDaily<T>(
  path: string | ((signal: AbortSignal) => Promise<T>) | null,
  version: number | object = 0, polling: number | { pollMs: number; keepLastOnError: boolean } = 0,
) {
  const { pollMs, keepLastOnError } = typeof polling === "number" ? { pollMs: polling, keepLastOnError: false } : polling;
  const w = useWords();
  const words = React.useRef(w);
  words.current = w;
  const [record, set] = React.useState<{ path: typeof path; data?: T; error?: string; loading: boolean }>();
  React.useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    let running = false;
    const load = async () => {
      if (running) return;
      running = true;
      set((old) => ({ path, data: old?.path === path ? old.data : undefined, loading: true }));
      try {
        const data = await (typeof path === "string" ? daily<T>(path, "GET", undefined, controller.signal) : path(controller.signal));
        if (!controller.signal.aborted) set({ path, data, loading: false });
      } catch (reason) {
        const denied = reason instanceof ApiError && [401, 403, 404].includes(reason.status);
        if (!controller.signal.aborted)
          set((old) => ({
            path,
            data: (keepLastOnError || !denied) && old?.path === path ? old.data : undefined,
            error: explain(reason, words.current),
            loading: false,
          }));
      } finally {
        running = false;
      }
    };
    if (!pollMs || !document.hidden) void load();
    const refresh = () => {
      if (!document.hidden) void load();
    };
    const timer = pollMs ? setInterval(refresh, pollMs) : undefined;
    if (pollMs) document.addEventListener("visibilitychange", refresh);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
      controller.abort();
    };
  }, [path, version, pollMs, keepLastOnError]);
  return record?.path === path ? record : { data: undefined, error: undefined, loading: !!path };
}

/** One write at a time, with its error in the reader's language. */
export function useTask() {
  const w = useWords();
  const [error, setError] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const lock = React.useRef(false);
  const run = async (task: () => Promise<void>) => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (reason) {
      setError(explain(reason, w));
    } finally {
      lock.current = false;
      setBusy(false);
    }
  };
  return { run, busy, error, clear: () => setError("") };
}

export { useNow, useClock } from "../use-clock";

export const label = "text-sm font-semibold text-slate-900";
export const sub = "text-xs leading-5 text-slate-600";
export const card = "min-w-0 rounded-xl border border-slate-200 bg-white p-4 shadow-sm sm:p-5";
export const choice =
  "inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs tabular-nums transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring ";
export const chosen = "bg-sky-100 font-semibold text-sky-800";
export const other = "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900";

export function WorkTime({ items, daily }: { items: Item[]; daily: number }) {
  const w = useWords();
  const { hourly } = React.useContext(DailyBuyer);
  const lines = hoursFor(hourly, items, daily, w);
  if (!lines.length) return null;
  return (
    <p className={cn(sub, "min-w-0 wrap-anywhere tabular-nums")}>
      {w(`$${daily} 约够 AI 连续干活：`, `Estimated nonstop AI time for $${daily} · `)}
      {lines.map((line, i) => (
        <React.Fragment key={line}>
          {i > 0 && " · "}
          <span className="inline-block max-w-full">{line}</span>
        </React.Fragment>
      ))}
    </p>
  );
}

export function Notice({ title, children, action, compact, tone = "warn" }: { title: string; children?: React.ReactNode; action?: React.ReactNode; compact?: boolean; tone?: "warn" | "danger" | "sky" | "neutral" }) {
  const tones = {
    neutral: "border-slate-300 bg-slate-50 text-slate-800",
    sky: "border-sky-300 bg-sky-50 text-sky-950",
    warn: "border-amber-300 bg-amber-50 text-amber-950",
    danger: "border-rose-300 bg-rose-50 text-rose-950",
  };
  return (
    <div role={tone === "danger" ? "alert" : "status"} className={cn("flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg border", compact ? "mt-3 px-3 py-2 text-xs leading-5" : "mt-4 px-4 py-3 text-sm leading-6", tones[tone])}>
      <div className="min-w-0 flex-1 basis-64 wrap-anywhere"><strong className="block font-semibold">{title}</strong>{children}</div>
      {action}
    </div>
  );
}

export function FixedModel({ model }: { model: string | null | undefined }) {
  const w = useWords();
  if (!model) return null;
  const name = modelName(model);
  return (
    <p className={cn(sub, "[overflow-wrap:anywhere]")}>
      {w(`不管工具请求哪个模型，都由 ${name} 回答，并按它的价格扣额度。`, `Whichever model a tool asks for, ${name} answers and its price is what your quota pays.`)}
    </p>
  );
}

/** 28 reads "0.28 折" in Chinese and "97.2% off" in English. */
export function Discount({ rate, burn }: { rate: number; burn?: Burn }) {
  const parts = priceParts(rate * 1000, burn, useWords());
  // Only a price with a finding is long enough to need a second line.
  if (parts.length === 1) return <Tag>{parts[0]}</Tag>;
  return (
    <span className="inline-block min-w-0 rounded bg-amber-100 px-1.5 text-[11px] font-semibold leading-5 tabular-nums text-amber-900">
      <PriceParts parts={parts} />
    </span>
  );
}

export function QuotaBar({ spent, quota, continuing, thin }: { spent: number; quota: number; continuing?: boolean; thin?: boolean }) {
  const w = useWords();
  const part = quota ? Math.min(100, (spent / quota) * 100) : 0;
  return (
    <div role="progressbar" aria-label={w("已用", "Used")} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(part)} className={cn("overflow-hidden rounded-full bg-slate-200", thin ? "h-1" : "h-2.5")}>
      <span className={cn("block h-full rounded-full transition-[width] duration-500 motion-reduce:transition-none", continuing ? "bg-sky-600" : part >= 100 ? "bg-rose-500" : part >= 80 ? "bg-amber-500" : "bg-accent")} style={{ width: `${part}%` }} />
    </div>
  );
}

export function Who({ offered, tag, compact, inline, children }: { offered: Offered; compact?: boolean; inline?: boolean; tag?: React.ReactNode; children?: React.ReactNode }) {
  const w = useWords();
  const logo = <ShareProviderLogo provider={{ providerIdentity: offered.providerIdentity ?? undefined, providerName: offered.providerType }} size={20} />;
  const plan = planName(offered, w);
  if (inline) return (
    <span className="flex min-w-0 items-center gap-1.5 text-sm" title={[plan, offered.shareName].filter(Boolean).join(" · ")}>
      <span aria-hidden className="flex shrink-0">{logo}</span>
      <span className="grid min-w-0">
        <strong className="truncate font-semibold text-slate-900">{plan}</strong>
        {offered.shareName && <span className="truncate text-xs text-slate-600">{offered.shareName}</span>}
      </span>
    </span>
  );
  return (
    <div className={cn("flex min-w-0 items-center gap-3", compact && "gap-2")}>
      <span aria-hidden className={cn("grid size-9 shrink-0 place-items-center rounded-lg border border-slate-200 bg-white", compact && "max-md:size-7")}>
        {logo}
      </span>
      <div className="min-w-0">
        <p className="flex min-w-0 flex-wrap items-center gap-x-2">
          <strong className={cn("min-w-0 break-words text-sm font-semibold text-slate-900", compact && "wrap-anywhere max-md:text-xs")}>{plan}</strong>
          {!compact && <VerificationBadge value={offered.source?.verification} />}
          {tag}
        </p>
        <div className={cn(sub, children ? "[overflow-wrap:anywhere]" : "truncate")}>{children ?? offered.shareName}</div>
      </div>
    </div>
  );
}

/** The whole block: grey is sold, blue is what you would take, light is left. */
export function Block({ total, sold, mine = 0, big, target, peak = 0 }: { total: number; sold: number[]; mine?: number; big?: boolean; target?: number; peak?: number }) {
  const w = useWords();
  const taken = sold.reduce((sum, part) => sum + part, 0);
  const left = Math.max(0, total - taken - mine);
  const part = (size: number, color: string, key: React.Key) =>
    size > 0 ? <i key={key} className={cn("h-full min-w-[3px] transition-[flex-grow] duration-200 motion-reduce:transition-none", color)} style={{ flex: `${size} 1 0` }} /> : null;
  const bar = (
    <div
      role="img"
      aria-label={
        w(`共 $${total}/天，已售 $${taken}`, `$${total} a day in all, $${taken} sold`) +
        (mine ? w(`，你选 $${mine}`, `, $${mine} for you`) : "") +
        w(`，剩 $${left}`, `, $${left} left`) +
        (target ? w(`，满 $${target} 成团`, `, goes ahead at $${target}`) : "")
      }
      className={cn("relative flex w-full gap-0.5 overflow-hidden bg-white", big ? "h-8 rounded-lg" : "h-3.5 rounded")}
    >
      {sold.map((size, index) => part(size, "bg-slate-400", index))}
      {part(mine, "bg-accent", "mine")}
      {part(left, "border border-slate-300 bg-slate-100", "left")}
      {peak > 0 && total > 0 && (
        <i aria-hidden className="absolute inset-y-1.5 left-0 min-w-0.5 rounded-r bg-slate-800" style={{ width: `${Math.min(100, peak / total * 100)}%` }} />
      )}
    </div>
  );
  // Where a group has enough buyers.
  if (!target || target >= total) return bar;
  return (
    <div className="relative">
      {bar}
      <i aria-hidden className="absolute -inset-y-1 w-0.5 -translate-x-1/2 rounded bg-slate-900" style={{ left: `${(target / total) * 100}%` }} />
    </div>
  );
}

export function Uptime({ days, average, watchedMs, inline, children }: { days: (number | null)[]; average: number | null; watchedMs?: number; inline?: boolean; children?: React.ReactNode }) {
  const w = useWords();
  const text = uptimeText(average, watchedMs, w);
  return (
    <div className={inline ? "flex min-w-0 items-center gap-1.5" : "grid gap-1"}>
      <div role="img" aria-label={w(`近 7 天可用率 ${text}`, `Uptime over 7 days: ${text}`)} className="flex gap-0.5">
        {days.map((day, index) => (
          <i
            key={index}
            title={
              (index === 6 ? w("最近 24 小时", "Last 24 hours") : w(`${6 - index} 天前`, `${6 - index} days ago`)) +
              ": " +
              (day === null ? w("还没有数据", "no data yet") : percent(day))
            }
            className={cn(
              inline ? "size-3 rounded-[3px]" : "size-3.5 rounded-[3px]",
              day === null ? "border border-slate-300 bg-white" : day < 900 ? "bg-rose-500" : day < 980 ? "bg-amber-500" : "bg-emerald-500",
            )}
          />
        ))}
      </div>
      <span className={cn(sub, "flex flex-wrap items-baseline gap-x-2 whitespace-nowrap tabular-nums")}>{text}{children}</span>
    </div>
  );
}

/** Type it, step it, or use the arrow keys. `options` limits it to what can
 * really be chosen; without it any multiple of the step between the ends is. */
export function Stepper({
  id,
  name,
  value,
  onChange,
  min = STEP,
  max = 100_000,
  options,
  size = "md",
}: {
  id: string;
  name: string;
  value: number;
  onChange: (value: number) => void;
  min?: number;
  max?: number;
  options?: number[];
  size?: "sm" | "md" | "shop";
}) {
  const w = useWords();
  const [text, setText] = React.useState(String(value));
  React.useEffect(() => setText(String(value)), [value]);
  const low = options ? (options[0] ?? value) : min;
  const high = options ? (options.at(-1) ?? value) : max;
  const snap = (wanted: number) =>
    options
      ? options.reduce((best, option) => (Math.abs(option - wanted) < Math.abs(best - wanted) ? option : best), low)
      : Math.min(high, Math.max(low, Math.round(wanted / STEP) * STEP));
  const step = (by: 1 | -1) => {
    if (!options) return onChange(Math.min(high, Math.max(low, value + by * STEP)));
    const next = by > 0 ? options.find((option) => option > value) : options.filter((option) => option < value).at(-1);
    if (next !== undefined) onChange(next);
  };
  const commit = () => {
    const next = snap(Number(text) || 0);
    setText(String(next));
    if (next !== value) onChange(next);
  };
  const button =
    "grid h-full shrink-0 place-items-center rounded-md text-slate-700 hover:bg-slate-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:text-slate-300 disabled:hover:bg-transparent " +
    (size === "sm" ? "w-9" : size === "shop" ? "w-9 lg:w-11" : "w-11");
  return (
    <div
      role="group"
      aria-label={name}
      className={cn(
        "inline-flex w-fit max-w-full items-center rounded-lg border border-input bg-white p-0.5 hover:border-slate-400 has-[input:focus-visible]:ring-2 has-[input:focus-visible]:ring-inset has-[input:focus-visible]:ring-ring",
        size === "sm" ? "h-9" : size === "shop" ? "h-[42px] shrink-0 lg:h-12" : "h-12",
      )}
    >
      <button type="button" className={button} aria-label={w("减少", "Less")} disabled={value <= low} onClick={() => step(-1)}>
        <Minus aria-hidden className="size-4" />
      </button>
      <label htmlFor={id} className={cn("flex min-w-0 cursor-text items-baseline justify-center font-semibold tabular-nums text-slate-900", size === "sm" ? "px-1 text-base" : size === "shop" ? "px-1 text-base lg:px-2 lg:text-2xl" : "px-2 text-2xl")}>
        <span className="sr-only">{name}</span>$
        <input
          id={id}
          inputMode="numeric"
          autoComplete="off"
          className="bg-transparent text-left font-semibold tabular-nums !outline-none"
          style={{ width: `${Math.max(2, text.length) + 0.4}ch` }}
          value={text}
          onChange={(event) => setText(event.target.value.replace(/\D/g, "").slice(0, 6))}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              commit();
            } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
              event.preventDefault();
              step(event.key === "ArrowUp" ? 1 : -1);
            }
          }}
        />
        <span className="ml-1 text-xs font-normal text-slate-600">{w("/天", "/day")}</span>
      </label>
      <button type="button" className={button} aria-label={w("增加", "More")} disabled={value >= high} onClick={() => step(1)}>
        <Plus aria-hidden className="size-4" />
      </button>
    </div>
  );
}

export function Points({ children }: { children: React.ReactNode[] }) {
  return (
    <ul className="grid gap-1.5 text-sm leading-6 text-slate-700">
      {children.map((point, index) => (
        <li key={index} className="flex gap-2">
          <Check aria-hidden className="mt-1 size-4 shrink-0 text-emerald-700" />
          <span className="min-w-0">{point}</span>
        </li>
      ))}
    </ul>
  );
}

export function Facts({ rows }: { rows: [React.ReactNode, React.ReactNode][] }) {
  return (
    <dl className="grid gap-1.5 text-sm">
      {rows.map(([name, value], index) => (
        <div key={index} className="flex items-baseline justify-between gap-4">
          <dt className="shrink-0 text-slate-600">{name}</dt>
          <dd className="min-w-0 text-right font-medium tabular-nums text-slate-900">{value}</dd>
        </div>
      ))}
    </dl>
  );
}
