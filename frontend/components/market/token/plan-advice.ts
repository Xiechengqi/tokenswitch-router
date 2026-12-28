import { familyKeyName } from "@/components/market/daily/model";
import { roundWalletUnits } from "@/lib/market-wallet-money";

/** What the buyer's last days would have cost on a daily-quota Share. */
export type PlanAdvice = {
  family: string;
  days: number;
  tokenUnits: string;
  monthlyTokenUnits: string;
  dailyUsd: number;
  offerId: string;
  shareName: string | null;
  monthlyPlanUnits: string;
  monthlyExtraUnits: string;
  savingUnits: string;
  overDays: number;
  uncoveredModels: string[];
};

type Words = (zh: string, en: string) => string;
type Stored = Pick<Storage, "getItem" | "setItem">;

const DOLLAR = 8_640_000n;
const HIDDEN_MS = 30 * 86_400_000;
const cents = (units: string) => roundWalletUnits(units, 2);
/** An estimate, so never rounded up. */
const dollars = (units: string) => `$${BigInt(units) / DOLLAR}`;

export const adviceHref = (offerId: string, dailyUsd: number) =>
  `/share-market/?offer=${encodeURIComponent(offerId)}&dailyUsd=${dailyUsd}`;

export function adviceText(w: Words, a: PlanAdvice) {
  const name = familyKeyName(a.family);
  const models = a.uncoveredModels;
  const rest: [string, string][] = [];
  if (a.overDays) rest.push([`有 ${a.overDays} 天会超出`, `${a.overDays === 1 ? "1 day goes" : `${a.overDays} days go`} over it`]);
  if (models.length) rest.push([`${models.join("、")} 不在包月里`, `${models.join(", ")} ${models.length === 1 ? "is" : "are"} not included`]);
  const extra = cents(a.monthlyExtraUnits);
  return {
    title: w(`换成包月，30 天约省 ${dollars(a.savingUnits)}`, `Save about ${dollars(a.savingUnits)} every 30 days with a subscription`),
    body: w(
      `最近 ${a.days} 天 ${name} 按量花了 ${cents(a.tokenUnits)}，折合 30 天约 ${cents(a.monthlyTokenUnits)}。每天 $${a.dailyUsd} 的包月，30 天只要 ${cents(a.monthlyPlanUnits)}。`
        + (rest.length ? `${rest.map(([zh]) => zh).join("，")}，这部分继续按量，30 天约 ${extra}。` : ""),
      `You spent ${cents(a.tokenUnits)} on ${name} tokens in the last ${a.days} days, about ${cents(a.monthlyTokenUnits)} per 30 days. A $${a.dailyUsd}-a-day subscription is ${cents(a.monthlyPlanUnits)} for 30 days.`
        + (rest.length ? ` ${rest.map(([, en]) => en).join(" and ").replace(/^./, (c) => c.toUpperCase())}; that part stays pay-as-you-go, about ${extra} per 30 days.` : ""),
    ),
  };
}

/** The same advice in a balance notice, or null when the notice has none. */
export function noticeAdvice(payload: Record<string, unknown>) {
  const a = payload.planAdvice as Partial<PlanAdvice> | null | undefined;
  if (!a || typeof a !== "object" || typeof a.family !== "string" || typeof a.offerId !== "string"
    || !Number.isSafeInteger(a.dailyUsd) || !Number.isSafeInteger(a.days)
    || ![a.tokenUnits, a.savingUnits].every((v) => typeof v === "string" && /^\d+$/.test(v))) return null;
  const name = familyKeyName(a.family), spent = cents(a.tokenUnits!), saving = dollars(a.savingUnits!);
  return {
    zh: `最近 ${a.days} 天 ${name} 按量花了 ${spent}；换成每天 $${a.dailyUsd} 的包月，30 天约省 ${saving}。`,
    en: `You spent ${spent} on ${name} tokens in the last ${a.days} days. A $${a.dailyUsd}-a-day subscription would save about ${saving} every 30 days.`,
    href: adviceHref(a.offerId, a.dailyUsd!),
  };
}

const key = (family: string) => `tokenswitch_plan_advice_hidden_until:${family}`;

export function adviceHidden(store: Stored, family: string, now: number) {
  try {
    return Number(store.getItem(key(family))) > now;
  } catch {
    return false;
  }
}

export function hideAdvice(store: Stored, family: string, now: number) {
  try {
    store.setItem(key(family), String(now + HIDDEN_MS));
  } catch {
    // Without storage it stays hidden until the page is loaded again.
  }
}
