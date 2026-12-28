"use client";

import { Button } from "@heroui/react";
import { Server } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { DashboardPendingClient } from "@/lib/types";
import { formatDateTime, formatRelativeTime } from "@/lib/utils";

/** Always use the Router's sign-in page. No link leads to an untrusted host. */
function signInPath(client: DashboardPendingClient, reject = false) {
  const params = new URLSearchParams({ id: client.installationId, client: client.subdomain, claim: "1" });
  if (reject) params.set("reject", "1");
  return `/client-login/?${params}`;
}

export function PendingClients({ clients }: { clients?: DashboardPendingClient[] }) {
  const { locale, t } = useLocaleText();
  if (!clients?.length) return null;
  const host = typeof window === "undefined" ? "" : window.location.host;
  return (
    <section aria-labelledby="pending-clients-title" className="min-w-0 rounded-xl border border-amber-200 bg-amber-50/60 px-3 sm:px-4">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2.5">
        <h3 id="pending-clients-title" aria-live="polite" className="inline-flex items-center whitespace-nowrap text-xs font-semibold uppercase tracking-wide text-amber-700">
          <Server aria-hidden className="mr-1.5 size-4" />
          {t("dashboard.pendingClients.title")}
          <span className="ml-1.5 tabular-nums text-amber-600">{clients.length}</span>
        </h3>
        <p className="text-xs leading-5 text-slate-600">{t("dashboard.pendingClients.hint")}</p>
      </div>
      <ul className="divide-y divide-amber-200/70 border-t border-amber-200/70">
        {clients.map(client => (
          <li key={client.installationId} className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 py-2">
            <div className="flex min-w-0 flex-1 basis-full flex-wrap items-baseline gap-x-3 gap-y-1 sm:basis-48">
              <span className="text-sm font-semibold text-slate-900 [overflow-wrap:anywhere]">
                {client.subdomain}{host && <span className="font-normal text-slate-600">.{host}</span>}
              </span>
              <time dateTime={new Date(client.createdAt).toISOString()} title={formatDateTime(client.createdAt, locale)} className="whitespace-nowrap text-xs text-slate-600">
                {formatRelativeTime(client.createdAt, locale)}
              </time>
            </div>
            <span className="inline-flex items-center gap-1.5 text-xs text-slate-700">
              <span aria-hidden className={`size-1.5 rounded-full ${client.online ? "bg-emerald-600" : "bg-slate-400"}`} />
              {t(client.online ? "dashboard.pendingClients.connected" : "dashboard.pendingClients.waiting")}
            </span>
            <div className="ml-auto flex items-center gap-2 text-xs">
              <a href={signInPath(client, true)} target="_blank" rel="noopener noreferrer"
                aria-label={`${t("dashboard.pendingClients.reject")} ${client.subdomain}`}
                className="inline-flex h-9 items-center rounded-lg px-2 font-medium text-slate-600 hover:text-slate-900 hover:underline focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                {t("dashboard.pendingClients.reject")}
              </a>
              {client.online ? (
                <a href={signInPath(client)} target="_blank" rel="noopener noreferrer"
                  aria-label={`${t("dashboard.pendingClients.claim")} ${client.subdomain}`}
                  className="inline-flex h-9 items-center rounded-lg border border-slate-300 bg-white px-3 font-medium text-slate-900 shadow-sm transition-colors hover:border-slate-400 hover:bg-slate-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring active:bg-slate-100">
                  {t("dashboard.pendingClients.claim")}
                </a>
              ) : (
                <Button isDisabled size="sm" variant="outline" className="h-9 rounded-lg border px-3 text-xs font-medium">
                  {t("dashboard.pendingClients.claim")}
                </Button>
              )}
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
