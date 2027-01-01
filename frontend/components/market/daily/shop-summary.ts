import { firstToken, seconds } from "../token/speed";
import { uptimeText } from "./messages";
import { forcedRefundCount, type Catalog, type Item, type Words } from "./model";

/** A poll keeps the last catalog while it loads, so loading must not bring the normal shop back for a moment. */
export function isEmptyShop({ data, error }: { data?: Catalog; error?: string }) {
  return !error && data?.items.length === 0;
}

/** The worker matches a purchasable amount and the same family key as the shop. */
export function shareAlertCriteria(wanted: number, whole: boolean, provider: string) {
  const family = provider ? { provider } : {};
  return whole ? { ...family, whole: true } as const : { ...family, whole: false, dailyUsd: wanted } as const;
}

export function shareAlertText(criteria: ReturnType<typeof shareAlertCriteria>, name: (key: string) => string, w: Words) {
  const provider = criteria.provider ? ` ${name(criteria.provider)} ` : "";
  if (criteria.whole) return w(
    `能整租${provider}时通知一次`,
    `Notify me once when I can rent a whole${provider || " "}Share.`,
  );
  return w(
    `能买到每天 $${criteria.dailyUsd} 的${provider}额度时通知一次`,
    `Notify me once when I can buy $${criteria.dailyUsd} of${provider || " "}quota per day.`,
  );
}

export const answeredWarning = (w: Words) => w(
  "近 7 天有请求由别的模型回答",
  "Another model answered some requests in the last 7 days",
);

/** Only count warnings that have something to say in the shop. */
export function shopReminder(
  { steady, privateDays, sellerRecord, answered }: Pick<Item, "steady" | "privateDays" | "sellerRecord" | "answered">,
  w: Words,
  notes: { incompatibleTool?: string; burn?: string | null; limit?: string; maintenance?: string | null },
) {
  const refunds = sellerRecord && forcedRefundCount(sellerRecord.claims);
  const lines = [
    notes.incompatibleTool && w(`用不了 ${notes.incompatibleTool}`, `Not for ${notes.incompatibleTool}`),
    answered && answeredWarning(w),
    steady === false && w("常中断", "Often down"),
    notes.burn,
    notes.limit,
    notes.maintenance,
    privateDays > 0 && w(`近 90 天私用 ${privateDays} 次`, `Used privately on ${privateDays} days`),
    refunds && w(`近 90 天退款 ${refunds} 次`, `${refunds} ${refunds === 1 ? "refund" : "refunds"} in 90 days`),
  ].filter((line): line is string => !!line);
  return lines.length ? { text: lines[0], more: lines.length - 1 } : null;
}

export function compactSpeed(speed: Item["speed"], w: Words, t: Parameters<typeof firstToken>[0]) {
  if (speed?.firstMsP50 != null) return firstToken(t, speed.firstMsP50);
  const success = speed?.successMilli;
  return success != null ? w(`成功 ${success / 10}%`, `${success / 10}% success`) : null;
}

export function mobileStats(item: Item, w: Words, t: Parameters<typeof firstToken>[0]) {
  const first = item.speed?.firstMsP50;
  const time = first != null && seconds(t, first);
  const left = item.availableDailyUsd;
  const amount = item.capacity?.dailyUsd.toLocaleString("en-US");
  return [
    item.whole
      ? amount && w(`约 $${amount}/天`, `~$${amount}/day`)
      : w(`剩 $${left}/天`, `$${left}/day left`),
    item.uptimeMilli != null && uptimeText(item.uptimeMilli, item.watchedMs, w),
    time && w(`首字 ${time}`, `${time} first token`),
  ].filter(Boolean).join(" · ");
}
