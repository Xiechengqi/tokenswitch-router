import type { MessageKey, MessageValues } from "@/lib/i18n";

export type RouterLogScope = "problems" | "all";
export type RouterLogEntry = { id: string; line: string };
export type RouterLogPage = {
  lines: RouterLogEntry[];
  nextBefore: string | null;
  searchedTo: string | null;
};

export const LIVE_LIMIT = 1000;

export function routerLogParams(scope: RouterLogScope, query = "", before?: string) {
  const params = new URLSearchParams({ scope });
  if (query.trim()) params.set("q", query.trim());
  if (before) params.set("before", before);
  return params;
}

export function parseRouterLog(line: string) {
  const match = /^(\d{4}-\d{2}-\d{2}T\S+)\s+(TRACE|DEBUG|INFO|WARN|ERROR)\s+(.*)$/.exec(line);
  if (!match || !Number.isFinite(Date.parse(match[1]))) {
    return { time: null, level: null, content: line };
  }
  return { time: match[1], level: match[2], content: match[3] };
}

// Match the server's ASCII-only case folding, including for literal punctuation.
function fold(value: string) {
  return value.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

export function addLiveLog(lines: RouterLogEntry[], entry: RouterLogEntry, query: string) {
  if (query && !fold(entry.line).includes(fold(query.trim()))) return lines;
  // The first 100 events can overlap history, including after a reconnect.
  if (lines.some((row) => row.id === entry.id)) return lines;
  return [entry, ...lines].slice(0, LIVE_LIMIT);
}

export type LogIssue = "expired" | "readFailed" | "disconnected" | "streamFailed" | "downloadFailed";
type Translate = (key: MessageKey, values?: MessageValues) => string;

export function logIssueText(t: Translate, issue: LogIssue) {
  return t(`logs.${issue}`);
}

export function logResultsText(t: Translate, scope: RouterLogScope, query: string, page: RouterLogPage) {
  if (!query.trim()) return page.lines.length ? "" : t(scope === "problems" ? "logs.emptyProblems" : "logs.emptyAll");
  const date = page.nextBefore && page.searchedTo ? new Date(page.searchedTo) : null;
  if (date && Number.isFinite(date.getTime())) {
    const [month, day, hour, minute] = [date.getMonth() + 1, date.getDate(), date.getHours(), date.getMinutes()]
      .map((n) => String(n).padStart(2, "0"));
    return t(page.lines.length ? "logs.searchedTo" : "logs.notFoundTo", { time: `${month}-${day} ${hour}:${minute}` });
  }
  return page.lines.length ? "" : t("logs.notFound");
}
