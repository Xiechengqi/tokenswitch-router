import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { Order } from "./common";

type Translate = ReturnType<typeof useLocaleText>["t"];

export function seconds(t: Translate, ms: number, precise = false) {
  const n = ms > 0 && ms < 50 ? "<0.1" : (ms / 1000).toFixed(precise || ms < 10_000 ? 1 : 0);
  return t("market.token.seconds", { n });
}

export function firstToken(t: Translate, ms: number) {
  return t("market.token.first") + " " + seconds(t, ms);
}

export function outputRate(t: Translate, rate: number) {
  return t("market.token.rate", { n: rate < 1 ? "<1" : Math.round(rate) });
}

export function timingText(t: Translate, { timing, attempts }: Pick<Order, "timing" | "attempts">) {
  if (!timing) return "";
  const { waitedMs, firstMs, totalMs } = timing;
  return [
    waitedMs > 0 && t("market.token.queued", { time: seconds(t, waitedMs) }),
    firstMs != null && t("market.token.first") + " " + seconds(t, firstMs, true),
    t("market.token.total", { time: seconds(t, totalMs, true) }),
    attempts > 1 && t("market.token.switched", { count: attempts - 1 }),
  ].filter(Boolean).join(" · ");
}
