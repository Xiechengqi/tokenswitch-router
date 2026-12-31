"use client";

import { useLocaleText } from "@/components/i18n/locale-provider";
import { SellerRequestNotice } from "@/components/market/seller-request-notice";
import type { Supply } from "@/components/market/token/common";
import { reviewable, SourceReview } from "@/components/market/token/source-review";
import { useClock, useNow, useWords } from "./common";
import { customSourceNotice } from "./messages";
import type { Offered } from "./model";

/** The name the seller typed, after the Share's own. */
export function SellerNamed({ source }: Pick<Offered, "source">) {
  const w = useWords();
  return source?.name ? <span className="text-slate-500"> · {w("卖家命名：", "Seller’s name: ")}{source.name}</span> : null;
}

/** One notice before paying: whose device answers and, for a self-entered
 * address, that nobody vouches for it. `trialUsd` when a trial is on offer. */
export function SellerNotice({ source, trialUsd }: Pick<Offered, "source"> & { trialUsd?: number }) {
  const w = useWords();
  const { t } = useLocaleText();
  const now = useNow(60_000);
  const clock = useClock();
  return (
    <SellerRequestNotice>
      {source?.custom ? customSourceNotice(source, t("common.sellerRequestNotice"), now, clock.day, w, trialUsd) : undefined}
    </SellerRequestNotice>
  );
}

export type SourceReviews = { rows?: Supply[]; settled: boolean; reload: () => void };

/** What buyers see of a custom source, and the way to have it checked. The
 * request is the Token Market's: one check counts in both markets. */
export function SellerSource({ share, reviews }: { share: Pick<Offered, "source" | "models"> & { shareId: string }; reviews: SourceReviews }) {
  const w = useWords();
  const now = useNow(60_000);
  if (!share.source?.custom) return null;
  const verified = !!share.source.verification && share.source.verification.expiresMs > now;
  const row = reviews.rows?.find((item) => item.shareId === share.shareId);
  const here = !!row && reviewable(w, row);
  return (
    <div className="mt-2 grid min-w-0 gap-1 text-xs leading-5 text-slate-600 [overflow-wrap:anywhere]">
      <p>
        {w("买家看到的是「自定义来源」，不会看到你填的名字当标题。", "Buyers see “Custom source” as the title, not the name you typed. ")}
        {verified
          ? w("本站已核验，买家会看到「本站核验」。", "This site has checked it, so they also see “Verified”.")
          : w("站长核验后会显示「本站核验」。", "Once the site owner has checked it, they also see “Verified”.")}
        {!here && !verified && reviews.settled ? (
          <a
            href={"/token-market/?view=selling&share=" + encodeURIComponent(share.shareId)}
            className="ml-1 rounded font-medium text-accent hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          >
            {w("去 Token 市场申请核验", "Ask for a review in the Token Market")}
          </a>
        ) : null}
      </p>
      {here ? <SourceReview s={row} suggestions={share.models} done={reviews.reload} /> : null}
    </div>
  );
}

