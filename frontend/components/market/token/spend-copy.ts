import type { KeyInfo, KeyState, Spend, Words } from "./common";
import { modelName } from "./model-groups";
import { priceBadge } from "./pricing";
import { roundWalletUnits } from "@/lib/market-wallet-money";

export function stateText(w: Words, state: KeyState) {
  return {
    active: w("可用", "Active"),
    paused: w("已暂停", "Paused"),
    expired: w("已过期", "Expired"),
    exhausted: w("额度用尽", "Limit reached"),
    invalid: w("已失效", "Invalid"),
    price_blocked: w("价格超过上限", "Over price cap"),
  }[state];
}

export function priceNote(w: Words, k: Pick<KeyInfo, "state" | "maxCoefficientPpm" | "lowestCoefficientPpm" | "blockedModels" | "moreBlockedModels">) {
  if (k.state === "price_blocked" && !k.blockedModels?.length && k.maxCoefficientPpm != null && k.lowestCoefficientPpm != null) {
    const cap = priceBadge(k.maxCoefficientPpm, w), low = priceBadge(k.lowestCoefficientPpm, w);
    return w(`最高 ${cap}，现在最低 ${low}`, `Cap ${cap}. Lowest now ${low}.`);
  }
  if ((k.state !== "active" && k.state !== "price_blocked") || !k.blockedModels?.length) return "";
  const parts = k.blockedModels.map(({ model, lowestCoefficientPpm }) => {
    const price = priceBadge(lowestCoefficientPpm, w);
    return modelName(model) + w(` 现在 ${price}，超过上限，用不了`, ` is now ${price}, above the cap and unavailable.`);
  });
  if (k.moreBlockedModels) parts.push(w(`另有 ${k.moreBlockedModels} 个`, `${k.moreBlockedModels} more`));
  return parts.join(w("。", " "));
}

export function trialText(w: Words, trial: NonNullable<Spend["trial"]>) {
  if (trial.used) return w("免费试用已用完，充值后继续。", "Your free trial is over. Top up to continue.");
  const amount = roundWalletUnits(trial.remainingUnits, 2, "down");
  if (trial.expiresMs == null) return w(`免费试用还剩 ${amount}，首次使用后7天内有效`, `${amount} free. Use it within 7 days of your first call.`);
  const end = new Date(trial.expiresMs).toLocaleDateString(w("zh-CN", "en-US"), { month: "short", day: "numeric", timeZone: "UTC" });
  return w(`免费试用还剩 ${amount}，到${end}`, `${amount} of free usage left until ${end}.`);
}

export function hasTrial(spend?: Spend) {
  return spend?.level === "out" && spend.trial?.used === false;
}

export function spendBlocksRequests(spend?: Spend) {
  return spend?.level === "busy" || (spend?.level === "out" && !hasTrial(spend));
}

export function spendShowsBalanceWarning(spend?: Spend) {
  return spend !== undefined && spend.level !== "ok" && !hasTrial(spend);
}

export function lowRunwayText(w: Words, spend: Spend) {
  const hours = spend.hoursLeft ?? 0;
  const duration = hours < 1 ? w("撑不到 1 小时", "less than 1 hour") : w(`约能用 ${hours} 小时`, `about ${hours} hours`);
  return { duration };
}

export function keyExhaustedText(w: Words, remaining: bigint, resetIn?: string) {
  const remainingZh = remaining > 0n && remaining < 864000n ? "剩余不足 $0.10，" : "";
  const remainingEn = remaining > 0n && remaining < 864000n ? "Less than $0.10 left. " : "";
  if (resetIn) {
    return w(
      `${remainingZh}新请求被拒绝，${resetIn}后恢复；提高额度可马上恢复`,
      `${remainingEn}New requests are refused until it resets in ${resetIn}. Raise the limit to resume now.`,
    );
  }
  return w(
    `${remainingZh}新请求被拒绝，提高额度后恢复`,
    `${remainingEn}New requests are refused. Raise the limit to resume.`,
  );
}
