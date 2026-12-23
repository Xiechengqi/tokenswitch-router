import type { ShareRequestLog } from "./types";

export type RequestLogTab = "text" | "image" | "video";

/** Mirrors the Router's `requestKind` rules, so a recent row reveals the same
 *  tab its history query would. */
function mediaKind(log: ShareRequestLog): "image" | "video" | undefined {
  if (log.isHealthCheck) return undefined;
  if (log.requestKind === "image" || log.requestKind === "video") return log.requestKind;
  const image = log.imageSummary;
  if (image && (image.isTest || (image.status !== "declared" && image.status !== "unused"))) return "image";
  return undefined;
}

/** Text is always there. Image and video show up once the Share has had one. */
export function requestLogTabs(
  recent: ShareRequestLog[],
  history: { image?: boolean; video?: boolean } = {},
): RequestLogTab[] {
  const seen = new Set(recent.map(mediaKind));
  return [
    "text",
    ...(["image", "video"] as const).filter(kind => history[kind] || seen.has(kind)),
  ];
}

export type RepairPage = { changed: number; hasMore: boolean; nextSequence: number };

/**
 * Walks the Client's log from the last position checked and fills in missing
 * image summaries. Bounded per run: a long history continues next time from
 * the saved position. Returns how many rows changed.
 */
export async function repairImageHistory({ load, save, fetchPage, stopped, maxPages = 10 }: {
  load: () => number;
  save: (sequence: number) => void;
  fetchPage: (afterSequence: number) => Promise<RepairPage>;
  stopped: () => boolean;
  maxPages?: number;
}): Promise<number> {
  let after = load();
  let changed = 0;
  for (let page = 0; page < maxPages && !stopped(); page++) {
    let result: RepairPage;
    try {
      result = await fetchPage(after);
    } catch {
      // The Client may be offline, or its log may have restarted below the
      // saved position. Start over next time rather than stay stuck on it.
      if (page === 0 && after > 0) save(0);
      break;
    }
    changed += result.changed;
    after = result.nextSequence;
    save(after);
    if (!result.hasMore) break;
  }
  return changed;
}

/** The saved position is only a shortcut, so unavailable storage is fine. */
export function imageHistoryCursor(shareId: string, installationId = "") {
  const key = `tokenswitch_image_history:${shareId}:${installationId}`;
  return {
    load: () => {
      try {
        const value = Number(localStorage.getItem(key));
        return Number.isSafeInteger(value) && value > 0 ? value : 0;
      } catch {
        return 0;
      }
    },
    save: (sequence: number) => {
      try {
        localStorage.setItem(key, String(sequence));
      } catch {
        // Private windows can refuse storage. The next visit starts over.
      }
    },
  };
}
