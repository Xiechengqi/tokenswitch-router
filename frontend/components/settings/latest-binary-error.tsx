import type { useLocaleText } from "@/components/i18n/locale-provider";

export function LatestBinaryError({ error, t }: {
  error?: string | null;
} & Pick<ReturnType<typeof useLocaleText>, "t">) {
  return (
    <div className="min-w-0 wrap-anywhere">
      {t("version.latestUnavailable")}
      {error && (
        <details>
          <summary className="h-9 cursor-pointer rounded-md text-xs font-medium leading-9 text-slate-600 focus-visible:outline-offset-[-2px]">
            {t("operations.audit.details")}
          </summary>
          <p className="whitespace-pre-wrap text-xs text-slate-600">{error}</p>
        </details>
      )}
    </div>
  );
}
