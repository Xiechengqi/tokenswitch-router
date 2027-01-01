import { ArrowRight } from "lucide-react";
import Link from "next/link";
import type { useLocaleText } from "@/components/i18n/locale-provider";
import { moneyCents, type Words } from "@/components/market/daily/model";
import { offerParams } from "@/components/market/daily/route";
import type { GuideShareOffer } from "@/components/market/guide/compare";
import type { AppLocale } from "@/lib/i18n";
import type { ShareView } from "@/lib/types";
import { canShowShareOffer } from "./board-share-view";
import { shareIsEnabled } from "./operational-status";

type Translate = ReturnType<typeof useLocaleText>["t"];
const textLink = "rounded font-semibold text-accent hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring";

export function ShareBuyingHint({ t, count, total, settled, elsewhere, token, trial }: {
  t: Translate; count: number; total: number; settled: boolean; elsewhere?: boolean; token?: boolean; trial?: string;
}) {
  let message = "";
  if (settled && token == null) message = t("dashboard.buying.unknown");
  else if (settled && count < total && (count || !elsewhere)) {
    message = count ? t(count === 1 ? "dashboard.buying.one" : "dashboard.buying.some", { count })
      : t(token ? "dashboard.buying.token" : "dashboard.buying.none");
  }
  return (
    <div className="grid min-w-0 text-xs leading-5 text-slate-600">
      <span aria-hidden className="invisible col-start-1 row-start-1 select-none">
        {t("dashboard.buying.token")} <span className="font-semibold">{t("dashboard.buying.market")}</span>
      </span>
      {message && <p className="col-start-1 row-start-1" data-share-buying-hint>
        {message}
        {!count && token != null && <> <Link prefetch={false} className={textLink} href={token ? trial || "/token-market/" : "/share-market/"}>
          {t(!token ? "dashboard.buying.notify" : trial ? "dashboard.buying.try" : "dashboard.buying.market")}
        </Link></>}
      </p>}
    </div>
  );
}

export function ShareOfferRow({ offer, locale, detail }: {
  offer?: GuideShareOffer; locale: AppLocale;
  detail?: { share: ShareView; listed: string[]; seats?: ReadonlySet<string>; t: Translate };
}) {
  if (detail && (!canShowShareOffer(detail.share) || !shareIsEnabled(detail.share))) return null;
  if (!offer) {
    if (!detail) return null;
    const { share, listed, seats, t } = detail;
    const listedNow = listed.includes(share.shareId);
    if (!listedNow && (share.freeAccess || seats?.has(share.shareId))) return null;
    const href = seats ? "/share-market/?focus=" + encodeURIComponent(share.shareId) : "/share-market/";
    return <p className="text-sm leading-5 text-slate-700">
      {listedNow ? <>{t("dashboard.buying.listed")} <Link className={textLink} prefetch={false} href={href}>
        {t("dashboard.buying.view")}
      </Link></> : t("dashboard.buying.private")}
    </p>;
  }
  const { offerId, dailyUsd, monthlyCents, whole, more, trial } = offer;
  const params = offerParams({ id: offerId, whole }, dailyUsd);
  const price = moneyCents(monthlyCents);
  const w: Words = (zh, en) => locale === "zh-CN" ? zh : en;
  const label = whole
    ? w(`整份出租 · 30 天 ${price}`, `Whole Share · ${price} for 30 days`)
    : more
      ? w(`每天 $${dailyUsd} 额度起 · 30 天 ${price} 起`, `From $${dailyUsd} a day · from ${price} for 30 days`)
      : w(`每天 $${dailyUsd} 额度 · 30 天 ${price}`, `$${dailyUsd} a day · ${price} for 30 days`);

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 border-t border-slate-200 pt-1 text-xs leading-5">
      <span className="min-w-0 flex-[1_1_9rem] wrap-anywhere font-medium tabular-nums text-slate-700">
        {label}{trial && w(" · 可试用", " · trial available")}
      </span>
      <Link
        href={`/share-market/?${params}`}
        prefetch={false}
        onClick={(event) => event.stopPropagation()}
        className="ml-auto inline-flex min-h-11 shrink-0 items-center gap-1 rounded px-1 font-semibold text-accent hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-ring md:min-h-9"
      >
        {w("去购买", "Buy")}
        <ArrowRight aria-hidden className="size-3.5" />
      </Link>
    </div>
  );
}
