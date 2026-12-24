import type { Supply, Words } from "./common";

/** When a listing ends by itself: at the suggested time, never, or at a time
 * the seller typed (`at`, local wall clock). */
export type End = { mode: "auto" | "never" | "at"; at: string };
type Source = Pick<Supply, "policy" | "defaultExpiresAt" | "resetMs" | "shareExpiresAt" | "serverNowMs">;

const HOUR = 3_600_000;
const localInput = (ms: number) => new Date(ms - new Date(ms).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
const nowOf = (s: Source) => s.serverNowMs ?? Date.now();

/** The suggested time, unless it has passed or is just the Share's own end. */
export function suggested(s: Source) {
  const at = s.defaultExpiresAt;
  return at > nowOf(s) && at !== s.shareExpiresAt ? at : undefined;
}

export function endOf(s: Source): End {
  const auto = suggested(s);
  const saved = s.policy?.expiresAt;
  const end = { at: saved || auto ? localInput(saved || auto!) : "" };
  // A new listing, or one that already ended, starts from the suggestion.
  if (!s.policy || (saved && saved <= nowOf(s)))
    return { mode: auto ? "auto" : "never", at: auto ? localInput(auto) : "" };
  if (!saved) return { ...end, mode: "never" };
  return { ...end, mode: saved === auto ? "auto" : "at" };
}

/** Milliseconds, `undefined` for no end of its own, `null` while invalid. */
export function endMs(s: Source, end: End): number | null | undefined {
  if (end.mode === "never") return undefined;
  if (end.mode === "auto") return suggested(s) ?? null;
  const saved = s.policy?.expiresAt;
  // An untouched time keeps its seconds.
  const at = saved && localInput(saved) === end.at ? saved : Date.parse(end.at);
  return at > nowOf(s) ? at : null;
}

/** Why the suggested time was picked. */
export function suggestionText(w: Words, s: Source) {
  const at = suggested(s);
  if (at === undefined) return "";
  if (at === s.resetMs) return w("上游额度重置时", "At upstream quota reset");
  if (!s.resetMs && Math.abs(at - nowOf(s) - 24 * HOUR) < HOUR / 6) return w("24 小时后", "In 24 hours");
  return w("上游订阅到期时", "When the upstream plan ends");
}

export function inText(w: Words, ms: number) {
  const hours = ms / HOUR;
  if (hours < 1)
    return w(`${Math.max(1, Math.round(hours * 60))} 分钟后`, `in ${Math.max(1, Math.round(hours * 60))} min`);
  if (hours < 48) return w(`约 ${Math.round(hours)} 小时后`, `in about ${Math.round(hours)} h`);
  return w(`约 ${Math.round(hours / 24)} 天后`, `in about ${Math.round(hours / 24)} days`);
}
