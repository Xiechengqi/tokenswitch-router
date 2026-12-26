import type { Spend } from "./common";

type Words = (zh: string, en: string) => string;

export function spendBlocksRequests(spend?: Spend) {
  return spend?.level === "busy" || spend?.level === "out";
}

export function spendShowsBalanceWarning(spend?: Spend) {
  return spend !== undefined && spend.level !== "ok";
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
