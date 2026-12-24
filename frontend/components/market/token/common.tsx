"use client";

import * as React from "react";
import { Alert, Button, Modal } from "@heroui/react";
import { Check, ChevronRight, Copy, Eye, EyeOff, TriangleAlert } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { ShareProviderLogo } from "@/components/dashboard/share-provider-logo";
import { authFetch, readAuthState } from "@/lib/auth";
import { formatWalletUnits, walletTopupHref } from "@/lib/market-wallet-money";
import { ApiError, parseJson } from "@/lib/api";
import type { ShareUserPolicy } from "@/lib/types";
import { rate, type EstimateMix } from "./pricing";

export type Words = (zh: string, en: string) => string;
export function useWords(): Words {
  const { locale } = useLocaleText();
  return (zh, en) => (locale === "zh-CN" ? zh : en);
}
export const field =
  "h-9 min-w-0 rounded-lg border border-input bg-white px-2.5 text-sm text-slate-900 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
export const heading = "shrink-0 whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-slate-500";
export const cards = "grid min-w-0 grid-cols-1 gap-3 sm:grid-cols-2 md:grid-cols-3 xl:grid-cols-4";
export const panel = "min-w-0 rounded-xl border border-slate-200 bg-white p-4 shadow-sm";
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
  rates: Record<string, Rates>;
  longContextThreshold: number | null;
  longContextInclusive: boolean;
};
/** One supplier's offer of a model. The same model from another supplier is
 * another row, with its own price and supply. */
export type Model = {
  quote?: string;
  model: string;
  supplier: string;
  coefficientPpm: number;
  price: Price | null;
  estimateMix?: EstimateMix | null;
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
  model: string;
  priceKey: string;
  enabled: boolean;
  /** Accepted suppliers. A number is this model's own coefficient; `null`
   * follows the supplier. */
  sources: Record<string, number | null>;
  revision?: number;
};
export type Supply = {
  verification?: import("@/lib/types").MarketVerification;
  requestReview?: boolean;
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
  available: boolean;
  defaultExpiresAt: number;
  cooldownUntil?: number;
  capacityReason?: string | null;
  resetMs?: number | null;
  configRevision: number;
  grantRevision: number;
  policy?: ShareUserPolicy;
  passthrough: boolean;
};
export type KeyState = "active" | "paused" | "expired" | "exhausted" | "invalid";
/** Suppliers a key may buy from, each with its models. `null` in place of a
 * list allows everything there, including what is added later. */
export type KeyScope = Record<string, string[] | null>;
export type KeyRules = {
  label: string;
  scope: KeyScope | null;
  maxCoefficientPpm: number | null;
  limitUnits: number | null;
  limitPeriod: "day" | "month" | "total";
  expiresMs: number | null;
};
export type KeyInfo = Omit<KeyRules, "limitUnits"> & {
  id: string;
  suffix: string;
  createdMs: number;
  lastUsedMs?: number | null;
  state: KeyState;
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
  legacySource?: boolean;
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
    cutoffMs: number;
    revision?: number;
    reason: string;
    shadow?: boolean;
    shadowDueUnits?: string;
    deltaUnits?: string;
  };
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
  price: { coefficientPpm: number; priceRevision: string; priceKey: string; commissionBps: number; price: Price };
  usage?: Record<string, number>;
  ceilingPpm?: number | null;
  lowestPpm?: number | null;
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
  claim?: {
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
  firstSuccess: number;
  retried: number;
  rescued: number;
  higher: number;
  sticky: number;
  different: number;
  qualityDifferent: number;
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
export const date = (ms?: number) =>
  ms ? new Date(ms).toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" }) : "—";
export const sum = (
  rows: Summary[],
  key: "todayUnits" | "monthUnits" | "pendingUnits" | "disputedUnits" | "heldUnits" | "shortfallUnits",
) => rows.reduce((v, row) => v + BigInt(row[key]), 0n);
export { multiple, parseMultiple, rate } from "./pricing";

export function Tariff({ price, ppm, netBps = 10000 }: { price: Price | null; ppm: number; netBps?: number }) {
  const w = useWords();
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
            <th className="w-[41%] font-normal">{w("每百万 Token", "Per 1M tokens")}</th>
            <th className="text-right font-normal">{w("标准", "Standard")}</th>
            {extended ? <th className="text-right font-normal">{w("长上下文", "Long")}</th> : null}
          </tr>
        </thead>
        <tbody>
          {rows.map(([key, label]) =>
            base[key] != null || extended?.[key] != null ? (
              <tr key={key}>
                <td>{label}</td>
                <td className="break-all text-right font-medium text-slate-900">{rate(base[key], ppm, netBps)}</td>
                {extended ? (
                  <td className="break-all text-right font-medium text-slate-900">
                    {rate(extended[key], ppm, netBps)}
                  </td>
                ) : null}
              </tr>
            ) : null,
          )}
        </tbody>
      </table>
      {extended ? (
        <p className={muted}>
          {w("长上下文按总输入", "Long pricing for total input")} {price.longContextInclusive ? "≥ " : "> "}
          {price.longContextThreshold?.toLocaleString()} tokens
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
      set((old) => ({ path, data: old?.path === path ? old.data : undefined, loading: true }));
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
      setError((e as Error).message);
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
  close,
  children,
  footer,
}: {
  title: string;
  subtitle?: React.ReactNode;
  close: () => void;
  children: React.ReactNode;
  footer?: React.ReactNode;
}) {
  return (
    <Modal.Backdrop isOpen isDismissable onOpenChange={(v) => !v && close()}>
      <Modal.Container placement="center">
        <Modal.Dialog className="w-[min(570px,calc(100vw-2rem))] max-w-none bg-white">
          <Modal.CloseTrigger />
          <Modal.Header>
            <Modal.Heading className="line-clamp-2 pr-10 [overflow-wrap:anywhere]" title={title}>
              {title}
            </Modal.Heading>
            {subtitle ? <p className="break-all pr-10 text-xs text-slate-600">{subtitle}</p> : null}
          </Modal.Header>
          <Modal.Body className="grid min-w-0 grid-cols-1 auto-rows-max gap-4 pt-3 text-sm">{children}</Modal.Body>
          {footer ? <Modal.Footer>{footer}</Modal.Footer> : null}
        </Modal.Dialog>
      </Modal.Container>
    </Modal.Backdrop>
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
export function CopyValue({ label, value, secret }: { label: string; value: string; secret?: "hidden" | "visible" }) {
  const [copied, setCopied] = React.useState(false);
  const [error, setError] = React.useState(false);
  const [hidden, hide] = React.useState(secret === "hidden");
  const w = useWords();
  return (
    <div className="grid min-w-0 gap-1">
      <label className={muted}>{label}</label>
      <div className="flex min-w-0 items-center gap-1 rounded-lg border border-slate-300 bg-slate-50 px-2">
        <code
          className={
            "min-w-0 flex-1 whitespace-pre-wrap py-2 text-xs [overflow-wrap:anywhere] " +
            (hidden ? "select-none" : "select-all")
          }
        >
          {hidden ? value.slice(0, 8) + "••••" + value.slice(-6) : value}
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
          aria-label={w("复制", "Copy") + " " + label}
          className="size-9 shrink-0"
          variant="ghost"
          onPress={async () => {
            try {
              await navigator.clipboard.writeText(value);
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

/** `gpt-6.1-sol` reads as "GPT-6.1 Sol". Other IDs are shown as they are. */
export function modelName(id: string) {
  const [, version, rest] = /^gpt-(\d[\w.]*)((?:-[a-z0-9.]+)*)$/i.exec(id) ?? [];
  if (!version) return id;
  const words = rest.split("-").filter(Boolean);
  return ["GPT-" + version, ...words.map((v) => v[0].toUpperCase() + v.slice(1))].join(" ");
}
/** Provider types a Client reports, with the name and logo buyers see. */
const SUPPLIERS: Record<string, [name: string, icon: string]> = {
  codex_oauth: ["OpenAI OAuth", "openai"],
  codex: ["OpenAI API Key", "openai"],
  router_verified: ["本站官验", "custom"],
  minimax_cn: ["MiniMax CN", "minimax"],
  minimax_global: ["MiniMax Global", "minimax"],
  volcengine_coding_plan: ["Volcengine Coding Plan", "doubao"],
  xiaomi_mimo_token_plan: ["MiMo CN", "xiaomimimo"],
  xiaomi_mimo_token_plan_sgp: ["MiMo SGP", "xiaomimimo"],
  openai: ["OpenAI", "openai"],
  openai_api: ["OpenAI API", "openai"],
  codex_api: ["OpenAI API", "openai"],
  openrouter: ["OpenRouter", "openrouter"],
  github_copilot: ["GitHub Copilot", "githubcopilot"],
  claude: ["Anthropic API", "claude"],
  claude_auth: ["Claude", "claude"],
  claude_oauth: ["Claude OAuth", "claude"],
  gemini: ["Gemini API", "gemini"],
  gemini_cli: ["Gemini CLI", "gemini"],
  antigravity_oauth: ["Antigravity", "gemini"],
  agy_oauth: ["Antigravity CLI", "gemini"],
  grok_oauth: ["Grok OAuth", "grok"],
  kimi_code: ["Kimi Code", "kimi"],
  deepseek_account: ["DeepSeek", "deepseek"],
  deepseek_api: ["DeepSeek API", "deepseek"],
  cursor_oauth: ["Cursor", "cursor"],
  cursor_apikey: ["Cursor API", "cursor"],
  kiro_oauth: ["Kiro", "kiro"],
  amazon_q_oauth: ["Amazon Q", "aws"],
  aws_bedrock: ["AWS Bedrock", "aws"],
  nvidia: ["NVIDIA", "nvidia"],
  ollama_cloud: ["Ollama Cloud", "ollama"],
  opencode_zen: ["OpenCode Zen", "opencode"],
  qoder_cosy: ["Qoder", "qoder"],
  devin_oauth: ["Devin", "devin"],
  codebuddy_oauth: ["CodeBuddy", "codebuddy"],
  workbuddy_oauth: ["WorkBuddy", "workbuddy"],
  trae_solo: ["Trae", "custom"],
  trae_raw_chat: ["Trae Raw", "custom"],
  trae_raw_chat_intl: ["Trae Intl", "custom"],
  muse_oauth: ["Muse", "meta"],
  muse_web: ["Muse Web", "muse"],
};
/** Suppliers a Codex Share can use, to set a price before one is online. */
export const CODEX_SUPPLIERS = [
  "codex_oauth",
  "codex",
  "openrouter",
  "grok_oauth",
  "minimax_cn",
  "minimax_global",
  "volcengine_coding_plan",
  "xiaomi_mimo_token_plan",
  "xiaomi_mimo_token_plan_sgp",
  "router_verified",
];
export const providerName = (id: string, w?: Words) =>
  id === "router_verified" && w ? w("本站官验", "Site verified") : (SUPPLIERS[id]?.[0] ?? id);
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
              icon: SUPPLIERS[id]?.[1],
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
export function LowBalance({
  view = "catalog",
  shortfall = "864000",
}: {
  view?: "catalog" | "keys" | "usage";
  shortfall?: string;
}) {
  const w = useWords();
  return (
    <Alert status="warning">
      <span className="text-sm leading-5">
        {w(
          "可用余额低于 $0.10，余款保留。请等待在途订单结算或",
          "Less than $0.10 available. Wait for pending orders to settle or ",
        )}
        <a className="whitespace-nowrap underline" href={walletTopupHref(shortfall, "/token-market/?view=" + view)}>
          {w("充值", "top up")}
        </a>
        {w("。", ".")}
      </span>
    </Alert>
  );
}
