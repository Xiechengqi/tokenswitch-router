"use client";

import type { Feedback } from "../claims";
import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { Check, ChevronRight, Copy, Eye, EyeOff, TriangleAlert } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { useMarketWalletBalance } from "../market-wallet-balance-provider";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { authFetch, readAuthState } from "@/lib/auth";
import { formatWalletUnits, roundWalletUnits, suggestedTokenTopupUnits, walletTopupHref } from "@/lib/market-wallet-money";
import { ApiError, parseJson } from "@/lib/api";
import type { ShareUserPolicy } from "@/lib/types";
import type { OfferStatus } from "./model-groups";
export { modelName, requestText } from "./model-groups";
import { officialPriceText, priceError, rate, type EstimateMixes, type OfficialChange } from "./pricing";
import { providerName, supplierIcon } from "./suppliers";
import { lowRunwayText, trialText } from "./spend-copy";
import { maskKey } from "./setup";
export { providerName } from "./suppliers";

export type Words = (zh: string, en: string) => string;
export function useWords(): Words {
  const { locale } = useLocaleText();
  return (zh, en) => (locale === "zh-CN" ? zh : en);
}

export function useStatusNames(): Record<OfferStatus, string> {
  const w = useWords();
  return {
    ready: w("可用", "Available"),
    busy: w("繁忙", "Busy"),
    offline: w("暂不可用", "Unavailable"),
    unpriced: w("暂无报价", "No quote"),
    paused: w("市场暂停", "Paused"),
  };
}
export const field =
  "h-9 min-w-0 rounded-lg border border-input bg-white px-2.5 text-sm text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
export const heading = "shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500";
export const cards = "grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 md:grid-cols-3 xl:grid-cols-4";
export const muted = "text-xs leading-5 text-slate-600";
export function tab(selected: boolean) {
  return (
    "inline-flex h-9 shrink-0 items-center gap-1.5 whitespace-nowrap rounded-lg px-2.5 text-xs outline-none transition-colors focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring " +
    (selected
      ? "bg-sky-100 font-semibold text-sky-800"
      : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900")
  );
}
export type Rates = {
  input: string;
  output: string;
  cacheRead: string | null;
  cacheWrite5m: string | null;
  cacheWrite1h: string | null;
};
export type Price = {
  resources?: Record<string, string>;
  rates: Record<string, Rates>;
  longContextThreshold: number | null;
  longContextInclusive: boolean;
};
/** One supplier's offer of a model. The same model from another supplier is
 * another row, with its own price and supply. */
export type Api = "responses" | "messages" | "chat" | "gemini";
/** The buyer APIs each supplier accepts. */
export type ApiRulesMap = Record<string, Api[]>;
export type Model = {
  capabilities?: import("../../../lib/share-catalog").ModelCapabilities;
  trialAvailable?: boolean;
  officialChange?: OfficialChange | null;
  searchPicos?: string | null;
  usageComparison?: import("../usage-comparison").UsageComparison | null;
  /** Set only while every seller that can take an order has a usage finding. */
  burnMilli?: import("../actual-price").Burn;
  api?: Api;
  endpoints?: Model[];
  quote?: string;
  model: string;
  supplier: string;
  coefficientPpm: number;
  price: Price | null;
  estimateMixes?: EstimateMixes;
  speed?: { firstMsP50: number; firstMsP90: number; tokensPerSecP50: number | null; samples: number } | null;
  available: number;
  busy: number;
  requests: number;
  successes: number;
  sampleMinutes: number;
  readyMinutes?: number;
  windows?: ({ ready: number; busy: number; samples: number } | null)[];
  availableMinutes: number;
  busyMinutes: number;
  /** Availability from 0 to 1 in each of the last 24 hours, oldest first. */
  hours?: (number | null)[];
};
export type Policy = {
  enabled: boolean;
  open: boolean;
  commissionBps: number;
  email: string;
  baseUrl: string;
  revision: number;
  minimumUnits: number;
};
export type Catalog = Policy & { models: Model[] };
export type Product = {
  apiRules?: ApiRulesMap;
  model: string;
  priceKey: string;
  enabled: boolean;
  /** Accepted suppliers. A number is this model's own coefficient; `null`
   * follows the supplier. */
  sources: Record<string, number | null>;
  revision?: number;
};
export type Supply = {
  rentedClient?: { name: string; endingAt?: number | null };
  searchReason?: "client_upgrade_required" | "unsupported" | "no_price" | null;
  requests7d?: number;
  speed?: { firstMsP50: number; sourceFirstMsP50?: number };
  verification?: import("@/lib/types").MarketVerification & { expiring?: boolean; listed?: boolean };
  review?: { state: "open" | "declined"; createdMs: number; reason?: string | null; retryMs?: number | null };
  customModels?: string[];
  unlistedModels?: { first: string | null; count: number };
  api?: Api;
  supplier?: string;
  eligible?: boolean;
  periods?: import("@/lib/types").ShareTokenPeriod[];
  selected?: boolean;
  follow?: boolean;
  quote?: string;
  coefficientPpm?: number;
  schedule?: import("./schedule").Schedule;
  serverNowMs?: number;
  stopped?: boolean;
  syncState?: string;
  controlRevision?: number;
  shareId: string;
  subdomain: string;
  name: string;
  model?: string;
  providerType?: string;
  authorized: boolean;
  needsConsent?: boolean;
  reason: string;
  blockScope?: "seller" | "share" | null;
  usageRejected?: { atMs: number; model: string; output: string; outputCap: string } | null;
  available: boolean;
  defaultExpiresAt: number;
  shareExpiresAt?: number | null;
  shareParallelLimit?: number;
  busyToday?: number;
  cooldownUntil?: number;
  capacityReason?: string | null;
  resetMs?: number | null;
  configRevision: number;
  grantRevision: number;
  policy?: ShareUserPolicy;
  passthrough: boolean;
};
export type TokenPause = "market_closed" | "buyer_paused";
export type Spend = {
  paused?: TokenPause | null;
  redeemableVoucherUnits?: string;
  trial?: { remainingUnits: string; expiresMs: number | null; used: boolean } | null;
  level: "ok" | "low" | "busy" | "out";
  availableUnits: string;
  perDayUnits: string;
  hoursLeft: number | null;
};
export type KeyState = "active" | "price_blocked" | "paused" | "expired" | "exhausted" | "invalid";
/** Suppliers a key may buy from, each with its models. `null` in place of a
 * list allows everything there, including what is added later. */
export type KeyScope = Record<string, string[] | null>;
export type KeyRules = {
  fallbackModel?: string | null;
  allowWebSearch?: boolean;
  label: string;
  scope: KeyScope | null;
  maxCoefficientPpm: number | null;
  limitUnits: number | null;
  limitPeriod: "day" | "month" | "total";
  expiresMs: number | null;
};
export type KeyInfo = Omit<KeyRules, "limitUnits"> & {
  subscriptionId?: string | null;
  id: string;
  suffix: string;
  createdMs: number;
  lastUsedMs?: number | null;
  state: KeyState;
  lowestCoefficientPpm?: number;
  blockedModels?: { model: string; lowestCoefficientPpm: number }[];
  moreBlockedModels?: number;
  paused: boolean;
  revision: number;
  limitUnits: string | null;
  spentUnits: string;
  heldUnits: string;
  monthUnits: string;
  periodStartMs: number | null;
  resetsMs: number | null;
};
export type Summary = {
  priceChange?: { fromPpm: number; toPpm: number; sinceMs: number };
  shareId?: string;
  model: string;
  requests: number;
  todayRequests: number;
  todayUnits: string;
  monthUnits: string;
  pendingUnits: string;
  disputedUnits: string;
  heldUnits: string;
  shortfallUnits: string;
  successes: number;
  shortfalls: number;
  cacheReads: number;
  inputs: number;
  firstSaleMs?: number;
  cancelled: number;
  dropped: number;
  unsettledSince?: number;
};
export type Order = {
  requestedModel?: string | null;
  trialValueUnits?: string | null;
  searchCount?: number;
  searchState?: number;
  routerEstimate?: import("../usage-comparison").RouterEstimate | null;
  api?: Api;
  timing?: { waitedMs: number; firstMs: number | null; totalMs: number } | null;
  paidOutMs?: number;
  cancelMs?: number;
  rule?: number;
  stopRule?: number;
  revision?: number;
  restrictions?: { id: string; kind: string; reason: string; reviewMs: number; createdMs: number }[];
  blocked?: string;
  blockedSince?: number;
  retryMs?: number;
  nextReviewMs?: number;
  allowedActions?: string[];
  reviewHistory?: {
    actor: string;
    action: string;
    at: number;
    details: { action?: string; reason?: string; kind?: string; note?: string; disposition?: string };
  }[];
  checkedMs?: number;
  exception?: { reason: string; createdMs: number; closedMs?: number; disposition?: string };
  evidence?: {
    source: string;
    usage?: Record<string, number> | null;
    cutoffMs: number;
    revision?: number;
    reason: string;
    shadow?: boolean;
    shadowDueUnits?: string;
    deltaUnits?: string;
  } | null;
  evidenceDueMs?: number;
  stop?: { basis: string; limit: number; gross: number; waived: number; estimate: number; executed: boolean };
  id: string;
  status: string;
  reason: string;
  model: string;
  paidUnits: string;
  dueUnits: string;
  feeUnits: string;
  startedMs: number;
  settledMs?: number;
  unlockMs?: number;
  referenceId?: string;
  attempts: number;
  payout?: string;
  shareId?: string;
  /** Who served it, which also set the price. */
  supplier?: string | null;
  /** The buyer's API key, or `web` for a preview in the browser. */
  keyId?: string;
  keyLabel?: string | null;
  seller?: string;
  buyer?: string;
  price: {
    coefficientPpm: number;
    priceRevision: string;
    priceKey: string;
    commissionBps: number;
    tier?: string;
    price: Price;
  };
  usage?: Record<string, number> | null;
  ceilingPpm?: number | null;
  lowestPpm?: number | null;
  lowestCost?: string | null;
  trace?: {
    id: string;
    scheduleRevision?: number | null;
    permitMs?: number | null;
    windowStartMs?: number | null;
    windowEndMs?: number | null;
    permitDeadlineMs?: number | null;
    orderDeadlineMs?: number | null;
    shareId: string;
    result: string;
    http?: number;
    revision?: number;
    supplier?: string;
    verification?: number;
    admissionVersion?: number;
    startedMs: number;
    outputMs?: number;
    finishedMs?: number;
    effect?: string;
    retrySafe?: number | null;
    retryAtMs?: number;
    decision?: {
      class: string;
      offered: number;
      eligiblePools: number;
      rejected: Record<string, number>;
      sticky: boolean;
      coefficientPpm: number;
      lowestPpm: number;
      waitedMs: number;
      pressure: boolean;
      degraded: boolean;
      modelActive: number;
      poolActive: number;
      capacity: number | null;
      policy: string;
      shadowDiffers: boolean;
      qualityDiffers?: boolean;
      reason: string;
    };
  }[];
  verified?: number;
  claim?: Feedback & {
    closeReason?: string;
    reason: string;
    createdMs: number;
    resolution?: "refunded" | "released" | "dismissed";
  };
};
export type SchedulingStats = {
  orders: number;
  attempts: number;
  finished: number;
  successful: number;
  sales?: number;
  firstSuccess: number;
  retried: number;
  rescued: number;
  higher: number;
  sticky: number;
  different: number;
  qualityDifferent: number;
  capacityRefusals: number;
  busy: number;
  waited: number;
  meanWaitMs: number | null;
  firstOutputP95: number | null;
  streams: number;
  streamErrors: number;
  topPool: number | null;
  topSeller: number | null;
  unavailable: number;
  capped: number;
  failures: { model: string; supplier: string; effect: string; reason: string; count: number }[];
};
export type Ledger = {
  conversation?: import("./conversation").Conversation | null;
  /** The last 30 days, by settlement day in UTC. */
  daily?: import("./trend").DailyRow[];
  /** Today, in days since 1970. */
  day?: number;
  /** What to call a Share, buyer or seller id, where the reader may know. */
  names?: Record<string, string>;
  claimSlots?: number;
  review?: {
    count: number;
    restricted: number;
    blocked: number;
    units: string;
    overdue: number;
    evidence: number;
    finance: number;
  };
  items: Order[];
  hasMore: boolean;
  summary: Summary[];
  wallet?: { availableUnits: string; heldUnits: string };
  events?: { actor: string; subject: string; at: number; action: string; details: unknown }[];
  openClaims?: number;
  blocks?: { kind: string; subject: string; reason: string }[];
  alerts?: { code: string; subject: string }[];
  circuits?: { scope: string; failures: number; reason: string; until: number }[];
};
export const money = (v: bigint | string | number = 0) => formatWalletUnits(String(v));
/** For totals read at a glance. Put `money` in the title. */
export const money2 = (v: bigint | string | number = 0) => roundWalletUnits(String(v), 2);
/** For a column of small amounts, so that the decimal points line up. */
export const money4 = (v: bigint | string | number = 0) => roundWalletUnits(String(v), 4);
export const date = (ms?: number) =>
  ms ? new Date(ms).toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" }) : "—";
export const sum = (
  rows: Summary[],
  key: "todayUnits" | "monthUnits" | "pendingUnits" | "disputedUnits" | "heldUnits" | "shortfallUnits",
) => rows.reduce((v, row) => v + BigInt(row[key]), 0n);
export { rate } from "./pricing";

export function OfficialPriceLine({ change }: { change?: OfficialChange | null }) {
  const text = officialPriceText(useWords(), change);
  return text ? <p className={muted + " min-w-0 tabular-nums [overflow-wrap:anywhere]"}>{text}</p> : null;
}

export function Tariff({
  price,
  ppm,
  netBps = 10000,
  compare = false,
}: {
  price: Price | null;
  ppm: number;
  netBps?: number;
  /** Strike through the list price in front of each discounted one. */
  compare?: boolean;
}) {
  const w = useWords();
  const cell = (value: string | null) => (
    <td
      className={"text-right font-medium text-slate-900 [overflow-wrap:anywhere]" + (compare ? " max-sm:py-1.5" : "")}
    >
      {compare && value != null && ppm < 1_000_000 ? (
        <s className="mr-1.5 font-normal text-slate-500 max-sm:block max-sm:mr-0 max-sm:text-[11px] max-sm:leading-4">
          <span className="sr-only">{w("官方价 ", "List price ")}</span>
          {rate(value, 1_000_000)}
        </s>
      ) : null}
      {rate(value, ppm, netBps)}
    </td>
  );
  if (!price) return <p className={muted}>{w("标准价格暂缺", "Tariff unavailable")}</p>;
  const base = price.rates["standard/base"];
  const extended = price.rates["standard/long"];
  if (!base) return null;
  const rows: [keyof Rates, string][] = [
    ["input", w("输入", "Input")],
    ["output", w("输出", "Output")],
    ["cacheRead", w("缓存读取", "Cache read")],
    ["cacheWrite5m", w("短期缓存写入", "Short cache write")],
    ["cacheWrite1h", w("长期缓存写入", "Long cache write")],
  ];
  return (
    <div className="grid min-w-0 gap-1.5">
      <table className="w-full table-fixed text-left text-xs leading-6 tabular-nums text-slate-700">
        <thead>
          <tr className="text-slate-500">
            <th className="w-[41%] font-normal">{w("每 100 万 Token", "Per 1M tokens")}</th>
            <th className="text-right font-normal">{w("常规", "Standard")}</th>
            {extended ? <th className="text-right font-normal">{w("长上下文", "Long context")}</th> : null}
          </tr>
        </thead>
        <tbody>
          {rows.map(([key, label]) =>
            base[key] != null || extended?.[key] != null ? (
              <tr
                key={key}
                className={compare ? "border-t border-slate-200 text-sm leading-9 max-sm:leading-5" : undefined}
              >
                <td>{label}</td>
                {cell(base[key])}
                {extended ? cell(extended[key]) : null}
              </tr>
            ) : null,
          )}
        </tbody>
      </table>
      {extended ? (
        <p className={muted}>
          {w("长上下文：总输入", "Long context: total input")} {price.longContextInclusive ? "≥ " : "> "}
          {price.longContextThreshold?.toLocaleString()} {w("Token", "tokens")}
        </p>
      ) : null}
    </div>
  );
}

export async function api<T>(path: string, method = "GET", data?: unknown, signal?: AbortSignal) {
  return parseJson<T>(
    await authFetch(
      path.startsWith("admin/") ? "/v1/admin/token-market/" + path.slice(6) : "/v1/token-market/" + path,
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

export function useData<T>(path: string | null, version = 0, pollMs = 0) {
  const [record, set] = React.useState<{ path: string; data?: T; error?: string; loading: boolean }>();
  React.useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    let running = false;
    const load = async () => {
      if (running) return;
      running = true;
      // A retry keeps the last answer and the last error, so neither blinks.
      set((old) => (old?.path === path ? { ...old, loading: true } : { path, loading: true }));
      try {
        const data = await api<T>(path, "GET", undefined, controller.signal);
        if (!controller.signal.aborted) set({ path, data, loading: false });
      } catch (e) {
        const denied =
          (e instanceof ApiError && [401, 403].includes(e.status)) ||
          (e instanceof Error && ["AbortError", "AuthError"].includes(e.name));
        if (!controller.signal.aborted)
          set((old) => ({
            path,
            data: !denied && old?.path === path ? old.data : undefined,
            error: (e as Error).message,
            loading: false,
          }));
      } finally {
        running = false;
      }
    };
    void load();
    const timer = pollMs
      ? setInterval(() => {
          if (!document.hidden) void load();
        }, pollMs)
      : undefined;
    return () => {
      clearInterval(timer);
      controller.abort();
    };
  }, [path, version, pollMs]);
  return record?.path === path ? record : { data: undefined, error: undefined, loading: !!path };
}
export function useAction() {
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
    } catch (e) {
      setError(priceError(w, e as Error));
    } finally {
      lock.current = false;
      setBusy(false);
    }
  };
  return { run, busy, error, clear: () => setError("") };
}
export function Empty({ children }: { children: React.ReactNode }) {
  return (
    <div className="rounded-md border border-dashed border-slate-200 px-4 py-10 text-center text-sm text-slate-500">
      {children}
    </div>
  );
}
export function Dialog({
  title,
  subtitle,
  dirty = false,
  close,
  children,
  footer,
}: {
  title: string;
  subtitle?: React.ReactNode;
  /** Holds unsaved input. Only the close button may discard it, not a stray click or Esc. */
  dirty?: boolean;
  close: () => void;
  children: React.ReactNode;
  footer?: React.ReactNode;
}) {
  return (
    <Modal.Backdrop isOpen isDismissable={!dirty} isKeyboardDismissDisabled={dirty} onOpenChange={(v) => !v && close()}>
      <Modal.Container placement="center">
        <Modal.Dialog className="w-[min(570px,calc(100vw-2rem))] max-w-none bg-white">
          <Modal.CloseTrigger />
          <Modal.Header>
            <Modal.Heading className="line-clamp-2 pr-10 [overflow-wrap:anywhere]" title={title}>
              {title}
            </Modal.Heading>
            {subtitle ? <p className="pr-10 text-xs text-slate-600 [overflow-wrap:anywhere]">{subtitle}</p> : null}
          </Modal.Header>
          <Modal.Body className="grid min-w-0 grid-cols-1 auto-rows-max gap-4 pt-3 text-sm">{children}</Modal.Body>
          {footer ? (
            // The line shows where a long form is cut off.
            <Modal.Footer className="-mx-6 -mb-2 border-t border-slate-200 px-6 pt-4">{footer}</Modal.Footer>
          ) : null}
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
  );
}
/** Rarely needed fields behind one line of text. */
export function More({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <details className="group/more text-xs">
      <summary className="inline-flex min-h-9 cursor-pointer list-none items-center gap-1 rounded-md pr-2 font-medium text-slate-700 outline-none hover:text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
        <ChevronRight
          aria-hidden
          className="size-3.5 text-slate-500 transition-transform group-open/more:rotate-90 motion-reduce:transition-none"
        />
        {label}
      </summary>
      <div className="grid gap-2 pt-1">{children}</div>
    </details>
  );
}
/** One sentence of risk. The rest opens on request. */
export function Risk({ children, more }: { children: React.ReactNode; more: React.ReactNode }) {
  return (
    <details className="group rounded-lg border border-amber-300 bg-amber-50 text-xs leading-5 text-amber-900">
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-lg px-3 py-2.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
        <TriangleAlert aria-hidden className="size-4 shrink-0" />
        <span className="min-w-0 flex-1 font-medium">{children}</span>
        <ChevronRight
          aria-hidden
          className="size-4 shrink-0 transition-transform group-open:rotate-90 motion-reduce:transition-none"
        />
      </summary>
      <p className="px-3 pb-2.5 pl-9">{more}</p>
    </details>
  );
}
export function CopyValue({
  label,
  onCopied,
  hideLabel = false,
  value,
  secret,
  masked,
  disabled,
}: {
  label: string;
  /** The label is already next to the box. */
  hideLabel?: boolean;
  onCopied?: () => void;
  value: string;
  secret?: "hidden" | "visible";
  /** Shown instead of the value until a copy fails and the reader needs the real one. */
  masked?: string;
  disabled?: boolean;
}) {
  const [copied, setCopied] = React.useState(false);
  const [error, setError] = React.useState(false);
  // The key may arrive after the first render, so only a choice is kept as state.
  const [choice, hide] = React.useState<boolean>();
  const hidden = choice ?? (secret === "hidden" || masked !== undefined);
  const w = useWords();
  return (
    <div className="grid min-w-0 gap-1">
      {hideLabel ? null : <span className={muted}>{label}</span>}
      <div className="flex min-w-0 items-start gap-1 rounded-lg border border-slate-300 bg-slate-50 px-2">
        <code
          className={
            "min-w-0 flex-1 whitespace-pre-wrap py-2.5 text-xs [overflow-wrap:anywhere] " +
            (hidden ? "select-none" : "select-all")
          }
        >
          {hidden ? (masked ?? maskKey(value)) : value}
        </code>
        {secret ? (
          <Button
            isIconOnly
            aria-label={hidden ? w("显示 API Key", "Show API key") : w("隐藏 API Key", "Hide API key")}
            className="size-9 shrink-0 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            variant="ghost"
            onPress={() => hide(!hidden)}
          >
            {hidden ? <Eye className="size-4" /> : <EyeOff className="size-4" />}
          </Button>
        ) : null}
        <Button
          isIconOnly
          isDisabled={disabled}
          aria-label={w("复制", "Copy") + " " + label}
          className="size-9 shrink-0 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          variant="ghost"
          onPress={async () => {
            try {
              await navigator.clipboard.writeText(value);
              onCopied?.();
              setError(false);
              setCopied(true);
              setTimeout(() => setCopied(false), 2000);
            } catch {
              hide(false);
              setError(true);
            }
          }}
        >
          {copied ? <Check className="size-4 text-emerald-700" /> : <Copy className="size-4" />}
        </Button>
      </div>
      {error ? (
        <Alert status="warning">{w("自动复制失败，请手动复制。", "Please copy the value manually.")}</Alert>
      ) : null}
    </div>
  );
}

/** Logo and name, or the logo alone where the name stands next to it. */
export function Provider({ id, logoOnly = false }: { id: string; logoOnly?: boolean }) {
  const w = useWords();
  const name = providerName(id, w);
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      <span aria-hidden className="inline-flex">
        <ShareProviderLogo
          provider={{
            providerIdentity: {
              schemaVersion: 1,
              category: "unknown",
              displayName: name,
              icon: supplierIcon(id),
              catalogVersion: "",
            },
          }}
        />
      </span>
      {logoOnly ? null : <span className="min-w-0 truncate">{name}</span>}
    </span>
  );
}
/** Each supplier once, in the order of the list. */
export const suppliersOf = (rows: { supplier: string }[]) => [...new Set(rows.map((r) => r.supplier))];
export function TrialGiven({ units }: { units?: string }) {
  const w = useWords();
  if (units == null) return null;
  return <span className="text-xs tabular-nums text-slate-600">{w("试用：今天送出 ", "Trials today ") + money2(units) + " / $1"}</span>;
}

export function LowBalance({
  view = "catalog",
  spend,
  shortfall = "864000",
}: {
  view?: "catalog" | "keys" | "usage";
  spend?: Spend;
  shortfall?: string;
}) {
  const w = useWords();
  const { t } = useLocaleText();
  const { wallet, unavailable } = useMarketWalletBalance();
  const vouchers = spend?.redeemableVoucherUnits ?? (unavailable ? undefined : wallet?.redeemableVoucherUnits);
  const redeem = vouchers && /^[1-9]\d*$/.test(vouchers) ? (
    <> {t("marketWallet.unredeemed", { amount: money2(vouchers) })}
      <a className="underline underline-offset-2 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring" href="/account/wallet/?task=redeem">
        {t("marketWallet.redeemVouchers")}
      </a>
    </>
  ) : null;
  const amount = spend ? suggestedTokenTopupUnits(spend.availableUnits, spend.perDayUnits) : shortfall;
  const href = walletTopupHref(amount, "/token-market/?view=" + view);
  const topupLink = (label: string) => (
    <a className="whitespace-nowrap underline" href={href}>
      {label}
    </a>
  );
  const topup = topupLink(w("充值", "Top up"));
  if (spend?.level === "out" && spend.trial) {
    return (
      <Alert status={spend.trial.used ? "warning" : "accent"}>
        <span className="text-sm leading-5">
          {trialText(w, spend.trial)} {spend.trial.used ? <>{topup}{redeem}</> : null}
        </span>
      </Alert>
    );
  }
  let text: React.ReactNode;
  if (spend?.level === "out" && BigInt(spend.perDayUnits) > 0n) {
    text = w(
      "余额不足 $0.10，Token 请求正在被拒绝。充值后自动恢复，Key 不用换。",
      "Balance is below $0.10, so Token requests are being refused. Top up to recover automatically; you do not need a new key.",
    );
  } else if (spend?.level === "low") {
    const { duration } = lowRunwayText(w, spend);
    text = w(
      `余额 ${money2(spend.availableUnits)}，按近 7 天最高日用量${duration}。`,
      `Balance is ${money2(spend.availableUnits)}; at your highest daily use in the last 7 days it lasts ${duration}.`,
    );
  } else {
    return (
      <Alert status="warning">
        <span className="text-sm leading-5">
          {w(
            "可用余额低于 $0.10，余款保留。请等待在途订单结算或",
            "Less than $0.10 available. Wait for pending orders to settle or ",
          )}
          {topupLink(w("充值", "top up"))}
          {w("。", ".")}{redeem}
        </span>
      </Alert>
    );
  }
  return (
    <Alert status={spend?.level === "out" ? "danger" : "warning"}>
      <span className="text-sm leading-5">
        {text} {topup}{redeem}
      </span>
    </Alert>
  );
}
