/* Pure arithmetic for the home-page market comparison. Money is integer
 * cents; the Token coefficient is integer millionths of the official price. */

export const GUIDE_DAILY_AMOUNTS = [15, 30, 60, 120] as const;
export type GuideDailyAmount = (typeof GUIDE_DAILY_AMOUNTS)[number];
export type GuideTierPrices = Partial<Record<`${GuideDailyAmount}`, number | null>>;
export type GuideTierSteady = Partial<Record<`${GuideDailyAmount}`, boolean | null>>;

export type MarketGuideFamily = {
  key: string;
  tokenPpm: number;
  share: GuideTierPrices;
  steady?: GuideTierSteady;
};

export type GuideShareOffer = {
  shareId: string;
  offerId: string;
  dailyUsd: number;
  monthlyCents: number;
  whole: boolean;
  more: boolean;
  trial: boolean;
};

export type GuidePlan = {
  provider: string;
  plan: string;
  label: string;
  dailyUsd: number;
  shareRateMilli: number | null;
  tokenRatePpm: number | null;
};

type GuideApp = "claude" | "codex" | "gemini";

export type MarketGuideResponse = {
  token: { open: boolean; models: number; lowestPpm: number | null; apps?: GuideApp[]; trial?: { model: string; supplier: string } | null } | null;
  share: {
    open: boolean; offers: number; from30: number | null; steady30?: boolean | null; items?: GuideShareOffer[];
    apps?: GuideApp[] | null; listed?: string[] | null;
    trial?: { offerId: string; dailyUsd: number; usdMicros: number; count: number } | null;
  } | null;
  client: { available: number; fromCents: number | null; approval: boolean } | null;
  families: MarketGuideFamily[];
  plans?: GuidePlan[];
};

export function marketStock(guide?: MarketGuideResponse) {
  const share = guide?.share;
  const token = guide?.token;
  if (!Array.isArray(share?.apps) || !Array.isArray(share.listed) || !Array.isArray(token?.apps)) return;
  return { share: !!share.apps.length, listed: share.listed, token: !!token.apps.length, trial: !!token.trial };
}

export type MarketComparison = {
  tokenCents: number;
  shareCents: number;
  cheaper: "token" | "share" | "tie";
  savingsCents: number;
  /** First day count in a 30-day month at which Token costs more than Share;
   * null when that does not happen by day 30. */
  breakEvenDays: number | null;
};

/** Estimated Token cost, rounded once to the nearest whole cent. */
export function tokenCostCents(dailyUsd: number, days: number, coefficientPpm: number) {
  const numerator = BigInt(dailyUsd) * BigInt(days) * BigInt(coefficientPpm);
  return Number((numerator + 5_000n) / 10_000n);
}

/** floor(Share 30-day price / one day of Token usage) + 1: the first day on
 * which Token strictly costs more. Null when that is after day 30. */
export function shareBreakEvenDays(dailyUsd: number, coefficientPpm: number, shareCents: number) {
  const oneDay = BigInt(dailyUsd) * BigInt(coefficientPpm);
  if (oneDay <= 0n) return null;
  const price = BigInt(shareCents) * 10_000n;
  const days = price / oneDay + 1n;
  return days <= 30n ? Number(days) : null;
}

export function availableGuideDailies(family: MarketGuideFamily) {
  return GUIDE_DAILY_AMOUNTS.filter((amount) => family.share[String(amount) as `${GuideDailyAmount}`] != null);
}

export function nearestGuideDaily(available: readonly GuideDailyAmount[], target: GuideDailyAmount) {
  return available.reduce<GuideDailyAmount | undefined>(
    (best, amount) =>
      best == null || Math.abs(amount - target) < Math.abs(best - target) || (Math.abs(amount - target) === Math.abs(best - target) && amount < best)
        ? amount
        : best,
    undefined,
  );
}

export function compareMarkets({
  dailyUsd,
  days,
  tokenPpm,
  shareCents,
}: {
  dailyUsd: number;
  days: number;
  tokenPpm: number;
  shareCents: number;
}): MarketComparison {
  const tokenCents = tokenCostCents(dailyUsd, days, tokenPpm);
  return {
    tokenCents,
    shareCents,
    cheaper: tokenCents < shareCents ? "token" : tokenCents > shareCents ? "share" : "tie",
    savingsCents: Math.abs(tokenCents - shareCents),
    breakEvenDays: shareBreakEvenDays(dailyUsd, tokenPpm, shareCents),
  };
}
