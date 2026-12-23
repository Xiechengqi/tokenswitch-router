"use client";

import { Card } from "@heroui/react";
import * as React from "react";
import { InfoHint } from "@/components/common/info-hint";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { choiceTabClass } from "@/components/settings/agent-detection-shared";
import { RequestModerationFeedback } from "./request-moderation-feedback";
import { RequestModerationCategories } from "@/components/settings/request-moderation-categories";
import { RequestModerationEvents } from "@/components/settings/request-moderation-events";
import { RequestModerationRules } from "@/components/settings/request-moderation-rules";
import { RequestModerationSamples } from "@/components/settings/request-moderation-samples";

import { ModerationOverviewPanel } from "./request-moderation-overview";
import { RequestModerationSettings } from "./request-moderation-settings";
import { getModerationSettings, type EventFilter, type ModerationSettings } from "@/lib/request-moderation-api";

const VIEWS = ["overview", "events", "feedback", "rules", "samples", "categories", "runtime", "settings"] as const;
type View = (typeof VIEWS)[number];

function readView(): View {
  if (typeof window === "undefined") return "overview";
  const requested = new URLSearchParams(window.location.search).get("view");
  return VIEWS.find((view) => view === requested) ?? "overview";
}

/**
 * 运维 → 请求拦截. One card with linked views. The view sits in `?view=` so a link
 * (for example from a Share's event list) can open it directly.
 */
export function RequestModerationPanel() {
  const { t } = useLocaleText();
  const [view, setView] = React.useState<View>("overview");
  const [initial, setInitial] = React.useState<EventFilter>({});
  const [settings, setSettings] = React.useState<ModerationSettings>();
  const [refresh, setRefresh] = React.useState(0);
  React.useEffect(() => {
    const ctrl = new AbortController();
    void getModerationSettings(ctrl.signal)
      .then((s) => {
        if (!ctrl.signal.aborted) setSettings(s);
      })
      .catch(() => {
        if (!ctrl.signal.aborted) setSettings(undefined);
      });
    return () => ctrl.abort();
  }, [view, refresh]);
  const baseId = React.useId();

  React.useEffect(() => {
    const read = () => setView(readView());
    read();
    window.addEventListener("popstate", read);
    return () => window.removeEventListener("popstate", read);
  }, []);

  function select(next: View, filter: EventFilter = {}) {
    setInitial(filter);
    if (next === view) return;
    const url = new URL(window.location.href);
    url.searchParams.set("view", next);
    window.history.replaceState(window.history.state, "", url);
    setView(next);
  }

  function onKeyDown(event: React.KeyboardEvent<HTMLDivElement>) {
    const index = VIEWS.indexOf(view);
    let next = -1;
    if (event.key === "ArrowRight") next = (index + 1) % VIEWS.length;
    else if (event.key === "ArrowLeft") next = (index - 1 + VIEWS.length) % VIEWS.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = VIEWS.length - 1;
    if (next < 0) return;
    event.preventDefault();
    select(VIEWS[next]);
    document.getElementById(`${baseId}-tab-${VIEWS[next]}`)?.focus();
  }

  return (
    <Card className="rounded-lg">
      <Card.Header className="flex-row flex-wrap items-start justify-between gap-2 space-y-0">
        <div className="flex min-w-0 items-center gap-1">
          <Card.Title>{t("operations.requestModeration.title")}</Card.Title>
          <InfoHint>{t("operations.requestModeration.description")}</InfoHint>
        </div>
        {settings ? (
          <div role="group" aria-label={t("moderation.review.state")} className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-slate-600">
            <span className="font-medium text-slate-900">
              {settings.mode === "off" ? t("moderation.mode.off") : settings.forceObserve ? t("moderation.review.force") : t("moderation.review.policy")}
            </span>
            <span>{t("moderation.review.enforced", { n: settings.enforcedCategories, total: settings.categoryCount })}</span>
            <span>
              {t(settings.guardKeyError ? "moderation.review.paused" : settings.guardReady ? "moderation.review.guardOn" : "moderation.review.guardOff")}
            </span>
            <span>v{settings.rulesetVersion}</span>
          </div>
        ) : null}
      </Card.Header>
      <Card.Content className="grid min-w-0 gap-5">
        <div role="tablist" aria-label={t("operations.requestModeration.views")} className="flex min-w-0 flex-wrap items-center gap-1" onKeyDown={onKeyDown}>
          {VIEWS.map((item) => (
            <button
              key={item}
              id={`${baseId}-tab-${item}`}
              type="button"
              role="tab"
              aria-selected={view === item}
              aria-controls={`${baseId}-panel`}
              tabIndex={view === item ? 0 : -1}
              onClick={() => select(item)}
              className={choiceTabClass(view === item)}
            >
              {t(`operations.requestModeration.view.${item}`)}
            </button>
          ))}
        </div>
        <div id={`${baseId}-panel`} role="tabpanel" aria-labelledby={`${baseId}-tab-${view}`} className="min-w-0">
          {view === "overview" || view === "runtime" ? (
            <ModerationOverviewPanel
              key={view}
              runtime={view === "runtime"}
              openEvents={(filter) => select("events", filter)}
              onRefresh={() => setRefresh((v) => v + 1)}
            />
          ) : null}
          {view === "feedback" ? <RequestModerationFeedback openEvent={(requestId) => select("events", { requestId })} openSamples={() => select("samples")} /> : null}
          {view === "settings" ? <RequestModerationSettings active onSaved={setSettings} /> : null}
          {view === "events" ? <RequestModerationEvents initial={initial} canManage={!!settings?.canManage} /> : null}
          {view === "rules" ? <RequestModerationRules openEvents={(filter) => select("events", filter)} onChange={() => setRefresh((v) => v + 1)} /> : null}
          {view === "samples" ? <RequestModerationSamples /> : null}
          {view === "categories" ? <RequestModerationCategories onChange={() => setRefresh((v) => v + 1)} /> : null}
        </div>
      </Card.Content>
    </Card>
  );
}
