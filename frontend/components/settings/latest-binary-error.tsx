import type { useLocaleText } from "@/components/i18n/locale-provider";

type Text = Pick<ReturnType<typeof useLocaleText>, "t">;

export function VersionDetails({ details, t }: { details?: string | null } & Text) {
  if (!details) return null;
  return (
    <details>
      <summary className="h-9 cursor-pointer rounded-md text-xs font-medium leading-9 text-slate-600 focus-visible:outline-offset-[-2px]">
        {t("operations.audit.details")}
      </summary>
      <p className="whitespace-pre-wrap wrap-anywhere text-xs text-slate-600">{details}</p>
    </details>
  );
}

export function LatestBinaryError({ error, t }: { error?: string | null } & Text) {
  return (
    <div className="min-w-0 wrap-anywhere">
      {t("version.latestUnavailable")}
      <VersionDetails details={error} t={t} />
    </div>
  );
}
