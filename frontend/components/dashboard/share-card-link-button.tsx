"use client";

import { toast } from "@heroui/react";
import { Share2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { shareCardUrl } from "@/lib/dashboard-nav";

export function ShareCardLinkButton({ shareId }: { shareId: string }) {
  const { t } = useLocaleText();
  const label = t("dashboard.shareCardLink");
  return (
    <button
      type="button"
      data-no-card-open
      data-no-row-drawer
      aria-label={label}
      title={label}
      className="inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-slate-300 bg-white text-slate-700 transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      onClick={async event => {
        event.stopPropagation();
        const url = shareCardUrl(window.location.origin, shareId);
        try {
          await navigator.clipboard.writeText(url);
          toast.success(t("dashboard.shareLinkCopied"));
        } catch {
          window.prompt(t("dashboard.copyShareLink"), url);
        }
      }}
    >
      <Share2 className="size-3.5" aria-hidden />
    </button>
  );
}
