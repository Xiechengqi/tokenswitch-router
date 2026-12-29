import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { VersionResponse } from "@/lib/types";
import { VersionDetails } from "./latest-binary-error";

type Text = Pick<ReturnType<typeof useLocaleText>, "locale" | "t">;

export function rollbackRefusal(code?: string) {
  if (code === "ROLLBACK_DATABASE_INCOMPATIBLE") return "incompatible";
  if (code === "ROLLBACK_CHECK_FAILED") return "check_failed";
}

export function rollbackStatus(
  info: Pick<VersionResponse, "rollback" | "rollbackPath"> | null,
  error: string,
  { locale, t }: Text,
  hasUpgradeBackup = false,
) {
  const previous = info?.rollback;
  const commit = previous?.commit?.trim();
  let target = commit && commit !== "dev" ? commit.slice(0, 7) : previous?.version || t("version.rollbackPrevious");
  const built = Date.parse(previous?.buildTime ?? "");
  if (Number.isFinite(built)) {
    const time = new Intl.DateTimeFormat(locale, {
      month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
    }).format(built);
    target = t("version.rollbackBuilt", { target, time });
  }

  const message = (() => {
    switch (previous?.state) {
      case "ready": return t("version.rollbackReady", { target });
      case "incompatible": return t("version.rollbackIncompatible");
      case "check_failed": return t("version.rollbackCheckFailed");
      case "missing": return t("version.rollbackUnavailable");
      default: return t("version.rollbackChecking");
    }
  })();

  return {
    enabled: previous?.state === "ready",
    confirmation: t("version.confirmRollback", { target }),
    content: (
      <div className="min-w-0 wrap-anywhere">
        <span role={error ? "alert" : "status"}>{message}</span>
        {hasUpgradeBackup && previous?.state === "incompatible" ? (
          <p>
            {t("version.backup.recover")}
            <a className="text-sky-800 underline underline-offset-2 focus-visible:outline-offset-[-2px]"
              href="https://github.com/Xiechengqi/tokenswitch-router/blob/HEAD/docs/operations/runbook-database-backup.md"
              target="_blank" rel="noopener noreferrer">{t("version.backup.guide")}</a>
          </p>
        ) : null}
        <VersionDetails details={[error, info?.rollbackPath].filter(Boolean).join("\n")} t={t} />
      </div>
    ),
  };
}
