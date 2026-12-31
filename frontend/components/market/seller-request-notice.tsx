"use client";

import type * as React from "react";
import { Info } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";

/** `children` replaces the usual text where more has to be said in one box. */
export function SellerRequestNotice({ children }: { children?: React.ReactNode }) {
  const { t } = useLocaleText();
  return (
    <p className="flex min-w-0 items-start gap-1.5 text-xs leading-5 text-slate-600">
      <Info aria-hidden className="mt-0.5 size-4 shrink-0" />
      <span className="min-w-0 [overflow-wrap:anywhere]">{children ?? t("common.sellerRequestNotice")}</span>
    </p>
  );
}
