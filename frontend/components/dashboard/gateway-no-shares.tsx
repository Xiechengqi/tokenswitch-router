"use client";

import Link from "next/link";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { marketStock } from "@/components/market/guide/compare";
import { useMarketGuide } from "@/components/market/guide/use-market-guide";
import { cn } from "@/lib/utils";

export function GatewayNoShares({ className }: { className: string }) {
  const { t } = useLocaleText();
  const guide = useMarketGuide(false);
  return <div className={className} aria-busy={!guide.settled}>
    <strong className="font-semibold text-slate-900">{t("gateway.noShare.title")}</strong>
    <NoShareOptions guide={guide} t={t} />
  </div>;
}

export function NoShareOptions({ guide, t }: {
  guide: ReturnType<typeof useMarketGuide>; t: ReturnType<typeof useLocaleText>["t"];
}) {
  if (!guide.settled) return <div aria-hidden className="h-36 sm:h-24" />;
  const stock = guide.failed ? undefined : marketStock(guide.data);
  const share = stock?.share ?? true;
  const token = stock?.token;
  const link = (href: string, label: string, primary: boolean) => (
    <Link href={href} prefetch={false} className={cn(
      "inline-flex h-9 items-center rounded-lg border px-3 text-[13px] font-medium text-slate-900 transition-colors duration-200 hover:bg-slate-50 pointer-coarse:h-11 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
      primary ? "border-slate-300 bg-white shadow-sm hover:border-slate-400 active:bg-slate-100" : "border-slate-200",
    )}>{label}</Link>
  );
  const tokenLink = token && link("/token-market/", t("gateway.noShare.tokenMarket"), !share);
  return <>
    <p className="max-w-md">{t(!stock ? "gateway.noShare.description" : share ? "gateway.noShare.buy" : "gateway.noShare.empty")}</p>
    {token && <p className="max-w-md">{t("gateway.noShare.token")}{stock.trial && <> {t("gateway.noShare.trial")}</>}</p>}
    <div className="flex min-w-0 flex-wrap justify-center gap-2">
      {share ? link("/share-market/", t("gateway.noShare.market"), true) : tokenLink}
      {link("/?tab=mine&view=client", t("gateway.noShare.client"), !share && !token)}
      {share ? tokenLink : link("/share-market/", t("gateway.noShare.notify"), false)}
    </div>
  </>;
}
