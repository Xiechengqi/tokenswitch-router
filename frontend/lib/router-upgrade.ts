import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import type { RouterUpgradeIdleWait, RouterUpgradeLog, RouterUpgradeOptions, RouterUpgradeSettings, RouterUpgradeStatus, RouterUpgradeTask } from "@/lib/types";

export const SINA_GITHUB_PROXY = "https://sina.dev";
const BYTES_PER_MB = 1_000_000;
const bytesPerStoredUnit = { "B/s": 1, "KiB/s": 1024, "MiB/s": 1024 * 1024 };

export function upgradeRateInput({ value, unit }: RouterUpgradeSettings["rate"]): string {
  if (value === null) return "";
  const bytes = value * bytesPerStoredUnit[unit];
  const whole = Math.floor(bytes / BYTES_PER_MB);
  const fraction = String(bytes % BYTES_PER_MB).padStart(6, "0").replace(/0+$/, "");
  return fraction ? `${whole}.${fraction}` : String(whole);
}

export function upgradeDownloadOptions(rate: string, proxy: string | null) {
  const options: RouterUpgradeOptions = {};
  const value = rate.trim();
  // Parse whole MB and fractional bytes separately to keep the byte limit exact.
  const decimal = /^(\d*)(?:\.(\d{0,6}))?$/.exec(value);
  const bytes = decimal ? Number(decimal[1]) * BYTES_PER_MB + Number((decimal[2] ?? "").padEnd(6, "0")) : NaN;
  const invalidRate = !!value && (!Number.isSafeInteger(bytes) || bytes < 1);
  if (value && !invalidRate) options.maxDownloadBytesPerSecond = bytes;
  let invalidProxy = false;
  if (proxy !== null) {
    const raw = proxy.trim();
    try {
      const url = new URL(raw);
      const prefix = url.href.replace(/\/+$/, "");
      invalidProxy = !/^https:\/\/[^/]/i.test(raw) || /[\\\s\p{Cc}?#]/u.test(raw) ||
        raw.length > 2048 || prefix.length > 2048 || !url.hostname || !!url.username || !!url.password || url.port === "0" ||
        raw.slice(8).split("/")[0].includes("@");
      if (!invalidProxy) options.githubProxyBaseUrl = prefix;
    } catch { invalidProxy = true; }
  }
  return { options, invalidRate, invalidProxy };
}

export const MAX_UPGRADE_IDLE_MINUTES = 24 * 60;

/** Whole minutes from 1 to 1440; blank means upgrade right away. */
export function upgradeIdleMinutes(input: string) {
  const value = input.trim();
  if (!value) return { minutes: null, invalid: false };
  const minutes = /^\d{1,4}$/.test(value) ? Number(value) : NaN;
  const invalid = !(minutes >= 1 && minutes <= MAX_UPGRADE_IDLE_MINUTES);
  return { minutes: invalid ? null : minutes, invalid };
}

export function upgradeIdleRelaxMinutes(minutes: number | null) {
  return Math.max(10, minutes ?? 0);
}

export function upgradeIdleWaitText(
  wait: RouterUpgradeIdleWait, now: number, locale: AppLocale,
  t: (key: MessageKey, values?: MessageValues) => string,
) {
  const since = Date.parse(wait.since ?? "");
  const elapsed = Number.isFinite(since) ? Math.max(0, Math.floor((now - since) / 60_000)) : 0;
  const { minutes, inFlight: count } = wait;
  if (wait.relaxedAt) return t("version.upgradeWaitingIdleRelaxed", { elapsed, minutes, count });

  const clock = (at: string | null) => at ? new Date(at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" }) : "--";
  const status = wait.readyAt
    ? t("version.upgradeWaitingIdleReady", { elapsed, last: clock(wait.lastActivityAt), ready: clock(wait.readyAt) })
    : t("version.upgradeWaitingIdleBusy", { elapsed, count });
  // Only the server can confirm the switch, even if the local clock runs ahead.
  const remaining = upgradeIdleRelaxMinutes(minutes) - elapsed;
  return remaining > 0 ? t("version.upgradeWaitingIdleFallback", { status, remaining, minutes }) : status;
}

export const ROUTER_UPGRADE_DISMISSED_PREFIX = "tokenswitch_router_upgrade_dismissed_v1:";
export const ROUTER_UPGRADE_LOG_LIMIT = 1000;

export function isRouterUpgradeTerminal(status: RouterUpgradeStatus) {
  return ["success", "failed", "cancelled", "interrupted"].includes(status);
}

export function routerUpgradeDismissedKey(accountId: string) {
  return `${ROUTER_UPGRADE_DISMISSED_PREFIX}${encodeURIComponent(accountId)}`;
}

export function mergeRouterUpgradeLogs(
  current: RouterUpgradeLog[], incoming: RouterUpgradeLog[], taskId: string,
) {
  const lines = new Map<number, RouterUpgradeLog>();
  for (const entry of [...current, ...incoming]) {
    if (entry.taskId === taskId && Number.isSafeInteger(entry.seq) && entry.seq > 0) lines.set(entry.seq, entry);
  }
  return [...lines.values()].sort((left, right) => left.seq - right.seq).slice(-ROUTER_UPGRADE_LOG_LIMIT);
}

/** A poll can finish after a newer SSE state. It must never regress a task. */
export function mergeRouterUpgradeTask(current: RouterUpgradeTask | null, incoming: RouterUpgradeTask) {
  if (!current) return incoming;
  if (current.taskId !== incoming.taskId) {
    return Date.parse(incoming.startedAt) < Date.parse(current.startedAt) ? current : incoming;
  }
  const newest = incoming.revision >= current.revision ? incoming : current;
  return { ...newest, logs: mergeRouterUpgradeLogs(current.logs, incoming.logs, newest.taskId) };
}
