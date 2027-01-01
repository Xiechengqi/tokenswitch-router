import { ArrowRight } from "lucide-react";
import Link from "next/link";
import { moneyCents, type Words } from "@/components/market/daily/model";
import { offerParams } from "@/components/market/daily/route";
import type { GuideShareOffer } from "@/components/market/guide/compare";
import type { AppLocale } from "@/lib/i18n";

export function ShareOfferRow({ offer, locale }: { offer?: GuideShareOffer; locale: AppLocale }) {
  if (!offer) return null;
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
