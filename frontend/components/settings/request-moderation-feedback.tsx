"use client";

import * as React from "react";
import { Alert, Button } from "@heroui/react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { choiceTabClass, SectionHeading } from "@/components/settings/agent-detection-shared";
import { listFeedback, reviewFeedback, type FeedbackItem, type FeedbackPage } from "@/lib/request-moderation-api";
import { formatDateTime } from "@/lib/utils";

const filters = ["all", "appealed", "open", "request_policy_rejected", "response_content_filtered", "model_refusal", "ambiguous_rejection"] as const;

export function RequestModerationFeedback({ openEvent, openSamples }: { openEvent: (requestId: string) => void; openSamples: () => void }) {
  const { t, locale } = useLocaleText();
  const [page, setPage] = React.useState<FeedbackPage>();
  const [user, setUser] = React.useState("");
  const [filter, setFilter] = React.useState<(typeof filters)[number]>("all");
  const [cursor, setCursor] = React.useState<number>();
  const [refresh, reload] = React.useReducer((n: number) => n + 1, 0);
  const [busy, setBusy] = React.useState(false);
  const [loading, setLoading] = React.useState(true);
  const [error, setError] = React.useState("");

  React.useEffect(() => {
    const controller = new AbortController();
    const params = new URLSearchParams();
    if (filter !== "all") params.set(filter === "appealed" || filter === "open" ? "review" : "kind", filter);
    if (user) params.set("userId", user);
    if (cursor) params.set("cursor", String(cursor));
    setLoading(true);
    setError("");
    listFeedback(params, controller.signal)
      .then((data) => { if (!controller.signal.aborted) setPage(data); })
      .catch((cause) => { if (!controller.signal.aborted) setError(String(cause)); })
      .finally(() => { if (!controller.signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [user, cursor, filter, refresh]);

  async function review(item: FeedbackItem, decision: "confirmed" | "dismissed") {
    setBusy(true);
    try {
      await reviewFeedback(item, decision);
      reload();
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  function focusUser(id: string) {
    setCursor(undefined);
    setFilter("all");
    setUser(id);
  }

  return (
    <div className="grid min-w-0 gap-4" aria-busy={loading}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SectionHeading>{t("feedback.title")}</SectionHeading>
        <div className="flex gap-2">
          <Button size="sm" variant="outline" className="h-9" onPress={openSamples}>{t("feedback.samples")}</Button>
          <Button size="sm" variant="outline" className="h-9" isDisabled={loading} onPress={reload}>{t("feedback.refresh")}</Button>
        </div>
      </div>
      <p className="text-sm leading-6 text-slate-600">{t("feedback.help")}</p>
      {page ? (
        <>
          <dl className="grid grid-cols-2 gap-3 rounded-lg bg-slate-50 p-4 sm:grid-cols-5">
            {(["total", "users", "rejections", "appealed", "confirmed"] as const).map((key) => (
              <div key={key}>
                <dt className="text-xs text-slate-600">{t(`feedback.${key}`)}</dt>
                <dd className="text-xl font-semibold tabular-nums text-slate-900">{page.summary[key]}</dd>
              </div>
            ))}
          </dl>
          {page.recurring.length ? (
            <details className="min-w-0 text-sm text-slate-700">
              <summary className="cursor-pointer font-medium">{t("feedback.recurring")}</summary>
              {page.recurring.map((row) => (
                <div key={row.userId} className="mt-2 flex flex-wrap items-center gap-2">
                  <Button size="sm" variant="outline" className="h-9 max-w-full" onPress={() => focusUser(row.userId)}>{row.userId}</Button>
                  <span className="text-xs">{t("feedback.pattern", { n: row.requests, days: row.days, shares: row.shares })}</span>
                </div>
              ))}
            </details>
          ) : null}
        </>
      ) : null}
      <div className="flex flex-wrap items-center gap-1">
        {filters.map((key) => (
          <button type="button" key={key} aria-pressed={key === filter} className={choiceTabClass(key === filter)}
            onClick={() => { setCursor(undefined); setFilter(key); }}>{t(`feedback.${key}`)}</button>
        ))}
        {user ? <Button variant="outline" size="sm" className="h-9" onPress={() => focusUser("")}>{t("feedback.clear", { user })}</Button> : null}
      </div>
      {error ? <Alert status="danger">{error}</Alert> : null}
      {loading ? <p role="status" className="text-sm text-slate-600">{t("feedback.loading")}</p> : !error && page ? (
        <div className="grid min-w-0 divide-y divide-slate-200">
          {!page.items.length ? <p className="rounded-md border border-dashed border-slate-300 px-4 py-10 text-center text-sm text-slate-600">{t("feedback.empty")}</p> : null}
          {page.items.map((item) => (
            <article key={item.id} className="grid min-w-0 gap-2 py-4 text-sm sm:grid-cols-[1fr_auto]">
              <div className="grid min-w-0 gap-1 break-words">
                <div className="flex flex-wrap items-center gap-2">
                  <strong className="text-slate-900">{t(`feedback.${item.kind}`)}</strong>
                  <code className="text-xs text-slate-600">{item.reason}</code>
                  <span className="rounded-md bg-slate-100 px-2 py-1 text-xs text-slate-800">{t(`feedback.${item.review}`)}</span>
                </div>
                <span className="break-all text-xs text-slate-600">{formatDateTime(item.createdMs, locale)} · {item.ingress} · Share {item.shareId}</span>
                <span className="break-all text-xs text-slate-700">{t("feedback.identity", { user: item.userId, n: item.rejections, repeats: item.repeats })}</span>
                <span className="break-all font-mono text-xs text-slate-600">{item.requestId}{item.attemptId ? " / " + item.attemptId : ""}</span>
                {item.cooldownUntilMs ? <span className="text-xs text-amber-800">{t("feedback.until", { time: formatDateTime(item.cooldownUntilMs, locale) })}</span> : null}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {item.eventId ? <Button size="sm" variant="outline" className="h-9" onPress={() => openEvent(item.requestId)}>{t("feedback.event")}</Button> : null}
                {item.review === "open" || item.review === "appealed" ? (
                  <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={() => void review(item, "confirmed")}>{t("feedback.confirm")}</Button>
                ) : null}
                {item.review !== "dismissed" ? (
                  <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={() => void review(item, "dismissed")}>{t("feedback.dismiss")}</Button>
                ) : null}
              </div>
            </article>
          ))}
        </div>
      ) : null}
      <div className="flex justify-end gap-2">
        {cursor ? <Button variant="outline" size="sm" className="h-9" onPress={() => setCursor(undefined)}>{t("feedback.first")}</Button> : null}
        {page?.nextCursor ? <Button variant="outline" size="sm" className="h-9" isDisabled={loading} onPress={() => setCursor(page.nextCursor ?? undefined)}>{t("feedback.next")}</Button> : null}
      </div>
    </div>
  );
}
