"use client";

import * as React from "react";
import type { ClientShareUse } from "@/lib/online-client-market";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { cn } from "@/lib/utils";

/** Compact explanation of the Shares keeping one Client from whole-client rental. */
export function ClientShareUseList({ shareUse, className }: { shareUse: ClientShareUse; className?: string }) {
  const { locale, t } = useLocaleText();
  const date = React.useMemo(() => new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }), [locale]);
  const shown = shareUse.shares.slice(0, 4);
  const more = shareUse.shares.length - shown.length;
  return (
    <div className={cn("grid gap-1.5", className)}>
      <ul className="grid gap-1">
        {shown.map((share) => (
          <li key={share.shareId} className="flex min-w-0 flex-wrap items-baseline gap-x-2 text-xs leading-5 text-muted-foreground">
            <span className="min-w-0 truncate font-medium text-foreground">{share.name}</span>
            <span className="whitespace-nowrap">
              {t(share.buyers === 1 ? "clientMarket.shareUse.buyers.one" : "clientMarket.shareUse.buyers.other", { count: share.buyers })}
              <span aria-hidden> · </span>
              {share.endsMs === null
                ? t("clientMarket.shareUse.seat")
                : share.trial
                  ? t("clientMarket.shareUse.trialThrough", { date: date.format(new Date(share.endsMs)) })
                  : t("clientMarket.shareUse.paidThrough", { date: date.format(new Date(share.endsMs)) })}
            </span>
          </li>
        ))}
      </ul>
      {more > 0 ? <p className="text-xs leading-5 text-muted-foreground">{t("clientMarket.shareUse.more", { count: more })}</p> : null}
      {shareUse.shares.some((share) => share.renewable) ? (
        <p className="text-xs leading-5 text-amber-800">{t("clientMarket.shareUse.renewable")}</p>
      ) : null}
    </div>
  );
}
