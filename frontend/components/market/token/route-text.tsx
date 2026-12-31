"use client";
/* Words and marks shared by the routing pages. */
import type { RentalTone } from "@/components/dashboard/share-market/rental-ui";
import type { Words } from "./common";
import type { Names } from "./route-model";

const DOT: Record<RentalTone, string> = {
  ok: "bg-emerald-500",
  info: "bg-sky-500",
  warn: "bg-amber-500",
  danger: "bg-rose-500",
  idle: "bg-slate-400",
};
export const INK: Record<RentalTone, string> = {
  ok: "text-slate-600",
  info: "text-sky-800",
  warn: "text-amber-800",
  danger: "text-rose-700",
  idle: "text-slate-600",
};

export function duration(w: Words, ms: number) {
  if (ms < 1000) return Math.round(ms) + w(" 毫秒", " ms");
  if (ms < 10_000) return (ms / 1000).toFixed(1) + w(" 秒", " s");
  if (ms < 60_000) return Math.floor(ms / 1000) + w(" 秒", " s");
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 60) return minutes + w(" 分 ", " min ") + Math.floor((ms % 60_000) / 1000) + w(" 秒", " s");
  if (minutes < 2880) return Math.floor(minutes / 60) + w(" 小时", " h");
  return Math.floor(minutes / 1440) + w(" 天", " days");
}
export const nameOf = (names: Names, id: string) => names[id] ?? id.slice(0, 8);

export function Dot({ tone, pulse }: { tone: RentalTone; pulse?: boolean }) {
  return (
    <span
      aria-hidden
      className={
        "size-1.5 shrink-0 rounded-full " + DOT[tone] + (pulse ? " animate-pulse motion-reduce:animate-none" : "")
      }
    />
  );
}

export const timeOf = (ms: number, locale: string) =>
  new Date(ms).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
const dayOf = (ms: number, locale: string) =>
  new Date(ms).toDateString() === new Date().toDateString()
    ? ""
    : new Date(ms).toLocaleDateString(locale, { month: "numeric", day: "numeric" }) + " ";
/** Another day carries its date too. */
export const whenOf = (ms: number, locale: string) =>
  dayOf(ms, locale) + timeOf(ms, locale);
export const clockOf = (ms: number, locale: string) =>
  dayOf(ms, locale) + new Date(ms).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hour12: false });
