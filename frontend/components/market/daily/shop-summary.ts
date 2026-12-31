import { firstToken, seconds } from "../token/speed";
import { forcedRefundCount, percent, type Item, type Words } from "./model";

/** Only count warnings that have something to say in the shop. */
export function shopReminder(
  { steady, privateDays, sellerRecord }: Pick<Item, "steady" | "privateDays" | "sellerRecord">,
  w: Words,
  notes: { incompatibleTool?: string; burn?: string | null; limit?: string; maintenance?: string | null },
) {
  const refunds = sellerRecord && forcedRefundCount(sellerRecord.claims);
  const lines = [
    notes.incompatibleTool && w(`用不了 ${notes.incompatibleTool}`, `Not for ${notes.incompatibleTool}`),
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
    item.uptimeMilli != null && percent(item.uptimeMilli),
    time && w(`首字 ${time}`, `${time} first token`),
  ].filter(Boolean).join(" · ");
}
