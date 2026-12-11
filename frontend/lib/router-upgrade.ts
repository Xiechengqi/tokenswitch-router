import type { RouterUpgradeLog, RouterUpgradeOptions, RouterUpgradeStatus, RouterUpgradeTask } from "@/lib/types";

export const SINA_GITHUB_PROXY = "https://sina.dev";
export type DownloadRateUnit = "KiB/s" | "MiB/s";
export function upgradeDownloadOptions(rate: string, unit: DownloadRateUnit, proxy: string | null) {
  const options: RouterUpgradeOptions = {};
  const value = rate.trim();
  const bytes = Number(value) * (unit === "KiB/s" ? 1024 : 1024 * 1024);
  const invalidRate = !!value && (!/^\d+$/.test(value) || !Number.isSafeInteger(bytes) || bytes < 1);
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
