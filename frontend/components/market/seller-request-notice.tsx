"use client";

import { Info } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";

export function SellerRequestNotice() {
  const { t } = useLocaleText();
  return (
    <p className="flex min-w-0 items-start gap-1.5 text-xs leading-5 text-slate-600">
      <Info aria-hidden className="mt-0.5 size-4 shrink-0" />
      <span className="min-w-0 [overflow-wrap:anywhere]">{t("common.sellerRequestNotice")}</span>
    </p>
  );
}
