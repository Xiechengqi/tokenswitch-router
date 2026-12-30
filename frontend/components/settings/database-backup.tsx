import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { BackupKind, DatabaseBackup } from "@/lib/types";
import { formatBytes, formatDateTime } from "@/lib/utils";
import { VersionDetails } from "./latest-binary-error";

const KIND = {
  daily: "version.backup.daily",
  manual: "version.backup.manual",
  "before-migration": "version.backup.upgrade",
} as const;

type Text = Pick<ReturnType<typeof useLocaleText>, "locale" | "t">;

export function backupState(data?: DatabaseBackup | null) {
  const visible = !!data && (data.turso || Array.isArray(data.files));
  const local = visible && !data?.turso;
  return {
    visible,
    local,
    poll: local && !!(data?.running || data?.offsite?.uploading),
    hasUpgrade: local && !!data?.files.some(file => file.kind === "before-migration"),
  };
}

export function DatabaseBackupStatus({ data, locale, t }: Text & { data: DatabaseBackup }) {
  if (data.turso) return <span>{t("version.backup.turso")}</span>;
  const { files, failure } = data;
  const kind = (value: BackupKind) => t(KIND[value]);
  const describe = (file: DatabaseBackup["files"][number]) =>
    [kind(file.kind), formatDateTime(file.at * 1000, locale), formatBytes(file.bytes)].join(" · ");
  const details = [
    data.directory,
    ...files.map(file => `${describe(file)}\n${file.path}`),
    [t(data.offsite?.enabled ? "version.offsite.keys" : "version.backup.keys"), ...data.keyFiles].join("\n"),
  ].join("\n\n");
  return (
    <div className="min-w-0 wrap-anywhere">
      <p role="status">
        {files.length ? `${describe(files[0])} · ${t("version.backup.count", { count: files.length })}` : t("version.backup.empty")}
      </p>
      {failure ? (
        <p role="alert" className="mt-1 text-amber-800">
          {t("version.backup.failure", {
            kind: kind(failure.kind), time: formatDateTime(failure.at * 1000, locale),
            reason: t(`version.backup.${failure.reason}`),
          })}
        </p>
      ) : null}
      <p className="mt-1 text-xs font-normal leading-5 text-slate-600">{t(data.offsite?.enabled ? "version.offsite.risk" : "version.backup.risk")}</p>
      <VersionDetails details={details} t={t} />
    </div>
  );
}
