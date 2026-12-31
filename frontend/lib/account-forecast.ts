import type { CoreShareApp } from "./share-app";

export type AccountForecast = {
  apps: CoreShareApp[];
  window: "seven_day" | "30_day";
  usedPercent: number;
  observedMs: number;
  runsOutMs: number | null;
  resetsAtMs: number;
};

// Keep the shop's wording and clock. The owner's estimate uses a part of the day.
export function limitTiming(end: string | null, reset: string, owner = false) {
  if (!owner) return [
    `${end ? `照现在的速度约 ${end} 用完，` : ""}${reset} 重置`,
    `${end ? `At this rate it may run out around ${end}. ` : ""}Resets at ${reset}`,
  ] as const;
  return [
    `${end ? `按这几天的平均速度，大约 ${end} 用完` : "随时可能用完"}，${reset} 重置`,
    `${end ? `At the recent average rate, it may run out around ${end}.` : "It could run out at any time."} Resets on ${reset}.`,
  ] as const;
}

export function forecastText(
  forecast: Pick<AccountForecast, "window" | "runsOutMs" | "resetsAtMs">,
  locale: string, now = Date.now(), timeZone?: string,
) {
  const { window, runsOutMs, resetsAtMs } = forecast;
  const zh = locale.startsWith("zh");
  const day = new Intl.DateTimeFormat(zh ? "zh-CN" : "en-US", { month: zh ? "long" : "short", day: "numeric", timeZone });
  const reset = day.format(resetsAtMs);
  if (runsOutMs === null) {
    const week = window === "seven_day";
    return zh ? `${week ? "本周" : "本期"}额度已用完，${reset} 重置`
      : `The ${week ? "weekly" : "30-day"} quota is used up. Resets on ${reset}.`;
  }
  let end = null;
  if (runsOutMs > now) {
    const hour = Number(new Intl.DateTimeFormat("en-US", { hour: "numeric", hourCycle: "h23", timeZone }).format(runsOutMs));
    const part = Math.floor(hour / 6);
    end = zh ? day.format(runsOutMs) + ["凌晨", "上午", "下午", "晚上"][part]
      : `the ${["early morning", "morning", "afternoon", "evening"][part]} of ${day.format(runsOutMs)}`;
  }
  return limitTiming(end, reset, true)[zh ? 0 : 1];
}
