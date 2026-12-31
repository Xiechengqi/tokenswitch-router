import { modelName } from "../token/model-groups";
import { refusal, shortDays, type Hourly, type Item, type Usual, type Words } from "./model";

const leaf = (id: string) => id.trim().toLowerCase().split("/").at(-1)!;
const forBuyer = (item: Item) => !item.whole && !item.own && !item.subscriptionId;

// A fresh quote can change the fixed model. Otherwise the shop has already
// checked the provider and its request filter against the public estimates.
function serves(item: Item, model: string) {
  if (item.fixedModel) return leaf(item.fixedModel) === leaf(model);
  if (item.hourlyModels) return item.hourlyModels.includes(model);
  return item.models.some((id) => leaf(id) === leaf(model));
}

export function hoursFor(hourly: Hourly[] | undefined, items: Item[], daily: number, w: Words) {
  const offers = items.filter(forBuyer);
  const lines = new Map<string, string>();
  for (const { model, usdPerHour } of hourly ?? []) {
    const id = leaf(model);
    if (!id || !(usdPerHour > 0) || lines.has(id) || !offers.some((item) => serves(item, model))) continue;
    const hours = daily / usdPerHour;
    const amount = hours > 10 ? Math.round(hours) : hours < 0.05 ? "<0.1" : hours.toFixed(1);
    const time = hours > 24 ? w("全天", "all day") : w(`${amount} 小时`, `${amount} h`);
    lines.set(id, `${modelName(id)} ${time}`);
    if (lines.size === 3) break;
  }
  return [...lines.values()];
}

export type UsualState = { loading: boolean; data?: Usual; error?: string };

// useDaily may retain an old answer during a refresh or after an error.
function readyUsual(state?: UsualState) {
  if (!state || state.loading || state.error) return;
  const { data } = state;
  if (!data?.dailyUsd || data.usedPicos.length < 3) return;
  return { dailyUsd: data.dailyUsd, usedPicos: data.usedPicos };
}

export function dayAdvice(state: UsualState | undefined, daily: number, w: Words, items: Item[], minimum?: number) {
  if (state?.loading) return { text: "" };
  const usual = readyUsual(state);
  if (!usual) {
    return {
      text: w(
        "拿不准就先选小的，优先买 7 天。有余量随时加，立即生效，只补剩余天数的差价。",
        "Unsure? Start small for 7 days if offered. Add quota when available. It starts right away. Pay just the difference for the days left.",
      ),
    };
  }
  const days = usual.usedPicos.length;
  const short = shortDays(usual, daily);
  const busy = usual.dailyUsd;
  let text = busy === minimum ? w(
    `你近 14 天有 ${days} 天在用。建议选最低额度 $${busy}。`,
    `You used AI on ${days} of the last 14 days. Try the $${busy} minimum.`,
  ) : w(
    `你近 14 天有 ${days} 天在用，用得多的时候一天约 $${busy}。`,
    `You used AI on ${days} of the last 14 days. About $${busy} a day on busy days.`,
  );

  // Taking all that is left never strands a remainder, even if today's selection would.
  const offers = items.filter((item) => forBuyer(item) && refusal(item, item.availableDailyUsd) === null);
  const maximum = offers.reduce((max, item) => Math.max(max, item.availableDailyUsd), 0);
  let suggested: number | undefined;
  if (maximum > 0 && busy > maximum) {
    text += w(`现在单份最多能买 $${maximum}。`, ` The most one Share offers right now is $${maximum}.`);
    if (daily < maximum) suggested = maximum;
  } else if (daily !== busy && offers.some((item) => refusal(item, busy) === null)) {
    suggested = busy;
  }
  return {
    text,
    suggested,
    warning: short ? w(
      `选 $${daily} 的话，这 ${days} 天里有 ${short} 天会提前用完。`,
      `At $${daily}, you'd have run out on ${short} of ${days} days.`,
    ) : undefined,
  };
}

// Warn only when the busy-day suggestion is higher and a day actually ran over.
export function checkoutAdvice(state: UsualState | undefined, daily: number, options: number[], w: Words) {
  const usual = readyUsual(state);
  if (!usual || usual.dailyUsd <= daily) return null;
  const short = shortDays(usual, daily);
  if (!short) return null;
  return {
    warning: w(`你近 14 天有 ${short} 天用得比这多。`, `You used more than this on ${short} of the last 14 days.`),
    suggested: options.includes(usual.dailyUsd) ? usual.dailyUsd : undefined,
  };
}
