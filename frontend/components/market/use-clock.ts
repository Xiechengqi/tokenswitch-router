"use client";

import * as React from "react";
import { useLocaleText } from "@/components/i18n/locale-provider";

export function useNow(everyMs = 30_000) {
  const [now, set] = React.useState(() => Date.now());
  React.useEffect(() => {
    const timer = setInterval(() => set(Date.now()), everyMs);
    return () => clearInterval(timer);
  }, [everyMs]);
  return now;
}

/** Days are UTC days. Everybody reads their edges in local time. */
export function useClock() {
  const { locale } = useLocaleText();
  return React.useMemo(() => {
    const day = new Intl.DateTimeFormat(locale, { month: "short", day: "numeric" });
    const time = new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
    const zoned = new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZoneName: "short" });
    return {
      day: (ms: number) => day.format(ms),
      time: (ms: number) => time.format(ms),
      at: (ms: number) => `${day.format(ms)} ${time.format(ms)}`,
      /** For text that is read elsewhere, maybe in another time zone. */
      zoned: (ms: number) => `${day.format(ms)} ${zoned.format(ms)}`,
    };
  }, [locale]);
}
