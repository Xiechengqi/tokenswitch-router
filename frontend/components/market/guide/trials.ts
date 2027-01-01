import { offerParams } from "../daily/route";
import { idOf, offerHref } from "../token/usage-view";
import type { MarketGuideResponse } from "./compare";

export type GuideTrials = { token?: string; share?: { amount: string; href: string } };

export function guideTrials(guide?: MarketGuideResponse, allowToken = true): GuideTrials {
  const trials: GuideTrials = {};
  const token = guide?.token?.open && guide.token.trial;
  if (allowToken && token) trials.token = offerHref(idOf(token), "calls");
  const share = guide?.share?.open && guide.share.trial;
  if (share) {
    const params = offerParams({ id: share.offerId, whole: false }, share.dailyUsd);
    params.set("intent", "trial");
    trials.share = { amount: "$" + share.usdMicros / 1_000_000, href: "/share-market/?view=catalog&" + params };
  }
  return trials;
}
