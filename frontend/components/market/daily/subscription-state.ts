import type { MessageKey, MessageValues } from "@/lib/i18n";
import type { TokenPause } from "../token/common";
import { startWaitNotice, subscriptionOutage } from "./messages";
import { DAY, duration, outageContinuation, overflowHalt, type DailyQuotaState, type Policy, type Subscription, type Words } from "./model";

export const runningSubscription = (s: Subscription) => s.status !== "ended" && !(s.status === "closing" && s.kind === "trial");
export const canConnect = (s: Subscription) => !!s.shareName && s.status === "active";
export const wholeUsage = (w: Words) => w("今天用量，不限额", "used today, no quota");
export const trialLimit = (policy?: Pick<Policy, "trialUsdMicros">) => (policy?.trialUsdMicros ?? 1_000_000) / 1_000_000;

export function subscriptionLimit(s: Subscription, policy?: Pick<Policy, "trialUsdMicros">) {
  if (s.whole) return null;
  return s.kind === "trial" ? trialLimit(policy) : s.currentDailyUsd;
}

export function subscriptionState(
  s: Subscription, now: number, quota: DailyQuotaState, w: Words,
  t: (key: MessageKey, values?: MessageValues) => string, at: (ms: number) => string, unsold: string[] = [],
  tokenPaused?: TokenPause | null,
) {
  const changedService = !!s.exit?.changes?.length;
  const downMs = s.outageSinceMs == null ? s.exit?.continuousMs : now - s.outageSinceMs;
  const overflow = s.status === "active" && !s.whole ? s.overflow : null;
  const outage = quota !== "exhausted" && subscriptionOutage(s, w, at);
  const paid = quota === "exhausted" && !!overflow?.limitUsd;
  const halt = overflowHalt(overflow, s.models, unsold, tokenPaused);
  const fallback = outageContinuation(s, halt);
  const continuing = (paid && !halt) || fallback === "running";
  const waiting = startWaitNotice(s, now, w, at);
  const state = waiting ?? (s.pending?.scheduled && s.pending.firstDay > Math.floor(now / DAY)
    ? { tone: "sky" as const, text: w(`${at(s.pending.firstDay * DAY)} 开始`, `Starts ${at(s.pending.firstDay * DAY)}`) }
    : s.status === "pending"
      ? { tone: "idle" as const, text: w("正在开通", "Starting") }
      : s.status === "renewing"
        ? { tone: "warn" as const, text: w("已暂停", "Paused") }
        : s.status === "closing"
          ? { tone: "idle" as const, text: w("正在结束", "Ending") }
          : s.outage && quota !== "exhausted"
            ? { tone: "danger" as const, text: downMs ? w(`已中断 ${duration(downMs, w)}`, `Down for ${duration(downMs, w)}`) : w("中断中", "Down") }
            : changedService ? { tone: "warn" as const, text: t("shareMarket.change.tag") }
            : paid
              ? continuing
                ? { tone: "sky" as const, text: t("shareMarket.overflow.running") }
                : { tone: "danger" as const, text: t(`shareMarket.overflow.halt.${halt ?? "limit"}`) }
            : quota === "exhausted"
              ? { tone: "danger" as const, text: w("今日额度已用完", "Daily quota used up") }
              : quota === "low"
                ? { tone: "warn" as const, text: w("今日额度快用完", "Daily quota low") }
                : { tone: "ok" as const, text: w("正常", "Working") });
  return { state, waiting, changedService, outage, paid, halt, fallback, continuing } as const;
}
