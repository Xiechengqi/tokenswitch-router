"use client";

import { ExternalLink } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";

/** Opens the Client's own web UI through its tunnel URL in a new tab. */
export function ClientLinkButton({ url }: { url: string }) {
  const { t } = useLocaleText();
  const label = t("dashboard.openClientUrl");
  return (
    <a
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      data-no-row-drawer
      aria-label={label}
      title={`${label} · ${url}`}
      className="inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-slate-300 bg-white text-slate-700 transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
      onClick={(event) => event.stopPropagation()}
    >
      <ExternalLink className="size-3.5" aria-hidden />
    </a>
  );
}
