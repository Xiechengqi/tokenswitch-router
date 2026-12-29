import type { useLocaleText } from "@/components/i18n/locale-provider";
import type { MetricsSnapshot } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";

export function StoppedTasks({ stoppedTasks, locale, t }: Pick<MetricsSnapshot, "stoppedTasks"> &
  Pick<ReturnType<typeof useLocaleText>, "locale" | "t">) {
  if (!stoppedTasks?.length) return null;
  return (
    <section className="min-w-0 rounded-xl border border-amber-300 bg-amber-50 px-4 py-3">
      <h3 className="text-xs font-semibold uppercase tracking-wide text-amber-800">
        {t("metrics.stoppedTasks.title")}
      </h3>
      <ul className="mt-2 grid gap-2 text-sm">
        {stoppedTasks.map((task) => (
          <li key={task.nameEn} className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
            <span className="min-w-0 break-words font-medium text-slate-900">
              {locale === "zh-CN" ? task.nameZh : task.nameEn}
              {task.autoRestart && <span className="ml-2 text-xs text-amber-800">{t("metrics.stoppedTasks.restarted")}</span>}
            </span>
            <time className="text-xs tabular-nums text-slate-700" dateTime={new Date(task.stoppedAt * 1000).toISOString()}>
              {formatDateTime(task.stoppedAt * 1000, locale)}
            </time>
          </li>
        ))}
      </ul>
    </section>
  );
}
