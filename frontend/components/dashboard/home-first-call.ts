import type { MarketGuideResponse } from "@/components/market/guide/compare";
import { guideTrials } from "@/components/market/guide/trials";
import type { KeyInfo, Spend } from "@/components/market/token/common";
import { firstCall } from "@/components/market/token/first-call";
import { hasTrial } from "@/components/market/token/spend-copy";

export const keySetupHref = "/token-market/?view=keys";

type FirstCallData = {
  guide?: MarketGuideResponse;
  hasMine: boolean;
  subscriptions?: number;
  hadSeat?: boolean;
  keys?: KeyInfo[];
  spend?: Spend;
  failed: boolean;
  dismissed: boolean;
};

export function homeFirstCall({ guide, hasMine, subscriptions, hadSeat, keys, spend, failed, dismissed }: FirstCallData) {
  if (failed || hasMine || subscriptions !== 0 || hadSeat !== false || !keys || !spend) return;
  if (spend.trial?.used || spend.trial?.expiresMs != null) return;
  const trial = hasTrial(spend);
  const progress = firstCall(keys, spend.level === "out", trial);
  if (!progress) return;
  const trials = guideTrials(guide, trial);
  if (!trials.token && !trials.share) return;
  return { trials, step: dismissed ? null : progress.key ? "setup" : "trial" } as const;
}

export function firstCallDismissed(userId: string, dismiss = false) {
  try {
    const key = "tokenswitch.home-first-call:" + userId;
    if (dismiss) localStorage.setItem(key, "1");
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}
