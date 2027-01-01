import * as React from "react";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { isAnswerDeferred } from "@/lib/model-routing-view";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import { formatQuotaTime } from "@/lib/share-value-quota";
import type { ModelRouteCooldown, ModelRoutingApp } from "@/lib/types";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;

export function cooldownText(cooldown: ModelRouteCooldown, t: T, locale: AppLocale = "zh-CN", now = Date.now()) {
  const seconds = cooldown.remainingSecs;
  if (cooldown.reason === "rate_limited") {
    const at = cooldown.resetsAtMs;
    let when: string;
    if (at && at > now + 60_000 && Number.isFinite(new Date(at).getTime())) {
      const today = new Date(at).toDateString() === new Date(now).toDateString();
      when = t("gateway.limit.resume", { time: formatQuotaTime(at, locale, today ? "time" : "short") });
    } else {
      when = seconds <= 0 ? t("modelHub.cooldown.probe")
        : seconds < 60 ? t("gateway.limit.seconds", { n: seconds })
        : t("gateway.limit.minutes", { n: Math.ceil(seconds / 60) });
    }
    return t("gateway.limit.rate", { when });
  }
  if (seconds <= 0) return isAnswerDeferred(cooldown) ? "" : t("modelHub.cooldown.probe");
  if (seconds < 60) return t("modelHub.cooldown.seconds", { n: seconds });
  return t("modelHub.cooldown.minutes", { n: Math.ceil(seconds / 60) });
}

function reason(item: ModelRouteCooldown, t: T) {
  if (item.scope === "route") return t("gateway.limit.route");
  if (item.reason === "offline") return t("gateway.limit.offline");
  if (item.reason === "unauthorized") return t("gateway.limit.auth");
  return t("gateway.limit.account");
}

/** Account cooldowns repeat once per matching saved rule. Show a single
 * notice per protocol and scope, with the longest remaining wait. */
export function ShareGatewayCooldown({ items, app, locale, t }: {
  items?: ModelRouteCooldown[];
  app?: ModelRoutingApp;
  locale?: AppLocale;
  t: T;
}) {
  const grouped = new Map<string, ModelRouteCooldown & { appType: ModelRoutingApp }>();
  for (const item of items ?? []) {
    if (isAnswerDeferred(item) || !item.appType || (app && item.appType !== app)) continue;
    const key = item.appType + "-" + item.scope;
    if ((grouped.get(key)?.remainingSecs ?? -1) < item.remainingSecs) {
      grouped.set(key, { ...item, appType: item.appType });
    }
  }
  if (!grouped.size) return null;
  return (
    <div className="grid min-w-0 gap-1 rounded-md border border-amber-300 bg-amber-50 px-2 py-1.5 text-xs leading-5 text-amber-900">
      {Array.from(grouped, ([key, item]) => (
        <p key={key} className="flex min-w-0 flex-wrap items-baseline gap-x-1.5 tabular-nums [overflow-wrap:anywhere]">
          <span className="font-medium">{t("gateway.limit.gateway", { app: SHARE_APP_LABELS[item.appType] })}</span>
          {item.reason !== "rate_limited" && <span>{reason(item, t)}</span>}
          <span>{cooldownText(item, t, locale)}</span>
          {item.window && <span>{item.window === "both" ? "5h + 7d" : item.window}</span>}
        </p>
      ))}
      {app && <p>{t("gateway.limit.hint")}</p>}
    </div>
  );
}
