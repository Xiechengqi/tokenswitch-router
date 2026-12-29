import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { AlertChannelState, RouterEntry } from "@/lib/types";
import { ownerAlertEmailWorks, type OwnerAlertEmail } from "@/lib/alerting";
import { formatDateTime } from "@/lib/utils";

type Text = Pick<ReturnType<typeof useLocaleText>, "locale" | "t">;

function entryStatus({ checkedAt, lastSuccessAt, reason, httpStatus }: RouterEntry, t: Text["t"]) {
  if (checkedAt == null) return <span className="text-slate-600">{t("metrics.entry.pending")}</span>;
  if (!reason) return <span className="text-emerald-700">{t("metrics.status.healthy")}</span>;
  if (lastSuccessAt == null) return <span className="text-amber-800">{t("metrics.entry.unconfirmed")}</span>;
  const detail = reason === "http" && httpStatus
    ? t("metrics.entry.httpStatus", { status: httpStatus })
    : t(`metrics.entry.reason.${reason}`);
  return <span className="text-rose-700">{t("metrics.entry.failed", { reason: detail })}</span>;
}

export function PublicEntries({ entries, locale, t }: Text & { entries?: RouterEntry[] }) {
  if (!entries?.length) return null;
  return (
    <section className="min-w-0 rounded-xl border bg-card px-4 py-3" aria-labelledby="public-entries">
      <h3 id="public-entries" className="text-xs font-semibold uppercase tracking-wide text-slate-500">
        {t("metrics.entry.title")}
      </h3>
      <dl className="mt-2 divide-y divide-slate-200 text-sm">
        {entries.map((entry) => (
          <div key={entry.id} className="grid min-w-0 grid-cols-1 items-baseline gap-x-4 gap-y-1 py-2 last:pb-0 md:grid-cols-[minmax(0,1fr)_minmax(0,1.5fr)_auto]">
            <dt className="min-w-0 font-medium text-slate-900">
              {t(`metrics.entry.${entry.id}`)}
              <span className="ml-2 text-xs font-normal text-slate-600 [overflow-wrap:anywhere]">{entry.address}</span>
            </dt>
            <dd>{entryStatus(entry, t)}</dd>
            <dd className="text-xs tabular-nums text-slate-600">
              {entry.checkedAt != null && (
                <time dateTime={new Date(entry.checkedAt * 1000).toISOString()}>
                  {t("metrics.entry.lastCheck", { time: formatDateTime(entry.checkedAt * 1000, locale) })}
                </time>
              )}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

export function OffsiteAlertNotice({ channels, email, t }: Pick<Text, "t"> & {
  email?: OwnerAlertEmail | null;
  channels?: Pick<AlertChannelState, "channel" | "enabled">[];
}) {
  if (!channels || channels.some(({ channel, enabled }) => enabled && (channel === "telegram" || channel === "bark"))) return null;
  const link = "inline-flex h-9 items-center rounded-md font-medium text-accent hover:underline focus-visible:outline-offset-[-2px]";
  const emailed = ownerAlertEmailWorks(email);
  const tone = emailed ? "border-slate-300 bg-slate-50 text-slate-700" : "border-amber-300 bg-amber-50 text-amber-900";
  return (
    <aside className={`flex min-w-0 flex-wrap items-center gap-x-4 rounded-xl border px-4 py-2 text-sm ${tone}`}>
      <span>{t(emailed ? "metrics.alerts.offsiteEmail" : "metrics.alerts.offsiteDisabled")}</span>
      <a className={link} href="/settings/?section=telegram">{t("metrics.alerts.telegramSettings")}</a>
      <a className={link} href="/settings/?section=bark">{t("metrics.alerts.barkSettings")}</a>
    </aside>
  );
}
