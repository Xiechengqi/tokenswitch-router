import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { OffsiteBackup } from "@/lib/types";
import { formatBytes, formatDateTime } from "@/lib/utils";

type Text = Pick<ReturnType<typeof useLocaleText>, "locale" | "t">;

export function OffsiteBackupStatus({ data, locale, t }: Text & { data: OffsiteBackup }) {
  const { settings, failure, reason, lastSuccess, enabled } = data;
  return (
    <div className="min-w-0 flex-1 basis-48 wrap-anywhere">
      <h4 className="text-sm font-semibold">{t("version.offsite.title")}</h4>
      <div className="mt-1 text-xs font-normal leading-5 text-slate-600">
        {enabled && settings ? (
          <p>{[
            settings.host, t("version.backup.count", { count: data.count }), data.bytes ? formatBytes(data.bytes) : "0 B",
            lastSuccess == null ? t("version.offsite.waiting") : t("version.offsite.last", { time: formatDateTime(lastSuccess * 1000, locale) }),
          ].join(" · ")}</p>
        ) : !reason ? <p>{t(settings ? "version.offsite.disabled" : "version.offsite.empty")}</p> : null}
        {enabled && data.uploading ? <p role="status">{t("version.offsite.uploading")}</p> : null}
        {enabled && failure ? (
          <p role="alert" className="text-amber-800">
            {t("version.offsite.failure", { time: formatDateTime(failure.at * 1000, locale), reason: t(`version.offsite.error.${failure.reason}`) })}
          </p>
        ) : null}
        {reason ? <p role="alert" className="text-rose-700">{t(`version.offsite.error.${reason}`)}</p> : null}
      </div>
    </div>
  );
}
