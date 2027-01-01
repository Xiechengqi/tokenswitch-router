export type Rule = { days: number[]; startMinute: number; endMinute: number };
export type Plan =
  | { mode: "always" }
  | { mode: "weekly"; timeZone: string; rules: Rule[] }
  | { mode: "once"; timeZone: string; startMs: number; endMs: number };
export type ScheduleEdit = { expectedScheduleRevision: number; plan: Plan };
export type OfferChange = {
  supplier: string;
  model: string;
  fromPpm: number;
  toPpm: number | null;
  atMs: number;
  feeBps: number;
};
export type Schedule = {
  allowWebSearch?: boolean;
  allowTrial?: boolean;
  trialTodayUnits?: string;
  confirmed?: boolean;
  restoreByMs?: number;
  offerChanges?: OfferChange[];
  officialChanges?: Record<string, import("./pricing").OfficialChange>;
  dailyListed?: boolean;
  demand?: {
    days: number;
    requests: number;
    mine: number;
    lower: number;
    topLower: { supplier: string; coefficientPpm: number; requests: number } | null;
    same: number;
    other: number;
  };
  /** Why the last confirmed listing ended, when the seller did not end it. */
  ended?: { reason: string; atMs: number } | null;
  listedScope?: { api: import("./common").Api; model: string; supplier: string; follow: boolean }[];
  declined?: [import("./common").Api, string][];
  scheduleRevision: number;
  plan: Plan | null;
  previousPlan?: Plan | null;
  serverNowMs?: number;
  problem?: string | null;
  open: boolean;
  expiresAt?: number | null;
  nextTransitionMs?: number | null;
  windows: { startMs: number; endMs: number | null; clipped: boolean }[];
  siblings?: string[];
  inFlight?: number;
};
export type ScheduleFeed = { schedules?: Record<string, Schedule>; serverNowMs?: number; scheduleVersion?: number };
export type Mode = "always" | "daily" | "weekly" | "once";
export const allDays = [1, 2, 3, 4, 5, 6, 7];
export const night = (days = allDays): Rule => ({ days, startMinute: 1320, endMinute: 480 });
export const clock = (n: number) =>
  n < 0 ? "" : [Math.floor(n / 60), n % 60].map((x) => String(x).padStart(2, "0")).join(":");
export const minutes = (s: string) => (s ? Number(s.slice(0, 2)) * 60 + Number(s.slice(3, 5)) : -1);

export function samePlan(saved: Plan | null | undefined, draft: Plan) {
  if (!saved || saved.mode !== draft.mode) return false;
  if (saved.mode === "always" || draft.mode === "always") return true;
  if (saved.timeZone !== draft.timeZone) return false;
  if (saved.mode === "once" && draft.mode === "once")
    return saved.startMs === draft.startMs && saved.endMs === draft.endMs;
  if (saved.mode !== "weekly" || draft.mode !== "weekly") return false;
  return (
    saved.rules.length === draft.rules.length &&
    saved.rules.every((rule, i) => {
      const other = draft.rules[i];
      return (
        rule.startMinute === other.startMinute &&
        rule.endMinute === other.endMinute &&
        rule.days.join() === other.days.join()
      );
    })
  );
}

export function wall(ms: number, timeZone: string) {
  try {
    const parts = new Intl.DateTimeFormat("en-CA", {
      timeZone,
      hourCycle: "h23",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    }).formatToParts(ms);
    const part = (key: string) => parts.find((x) => x.type === key)?.value;
    return part("year") + "-" + part("month") + "-" + part("day") + "T" + part("hour") + ":" + part("minute");
  } catch {
    return "";
  }
}

// Round-trip the possible offsets on either side of the date. A gap
// has no matching instant. A fold needs a deliberate choice of offset.
export function instants(local: string, zone: string) {
  const naive = Date.parse(local + ":00Z");
  if (!Number.isFinite(naive)) return [];
  const options = new Set<number>();
  for (const delta of [-86400000, 0, 86400000]) {
    const probe = naive + delta;
    const date = wall(probe, zone);
    if (!date) return [];
    const candidate = naive + probe - Date.parse(date + ":00Z");
    if (wall(candidate, zone) === local) options.add(candidate);
  }
  return [...options].sort((a, b) => a - b);
}

export type Dates = { start: string; end: string; startMs?: number; endMs?: number };
export function tonight(now: number, zone: string, remaining = false): Dates {
  const today = wall(now, zone);
  if (!today) return { start: "", end: "" };
  const day = today.slice(0, 10);
  const tomorrow = new Date(Date.parse(day + "T00:00:00Z") + 86400000).toISOString().slice(0, 10);
  return remaining
    ? { start: today, end: day + "T08:00", startMs: Math.floor(now / 60000) * 60000 }
    : { start: day + "T22:00", end: tomorrow + "T08:00" };
}
export function overlaps(rules: Rule[]) {
  const week = 7 * 1440;
  const spans = rules.flatMap((r) =>
    r.days.map((day) => {
      const start = (day - 1) * 1440 + r.startMinute;
      return [start, start + ((r.endMinute - r.startMinute + 1440) % 1440)] as const;
    }),
  );
  const sorted = spans.map(([a, b]) => [a, a === b ? a + 1440 : b]).sort((a, b) => a[0] - b[0]);
  return sorted.some(([, end], i) => end > (sorted[i + 1]?.[0] ?? sorted[0][0] + week));
}
