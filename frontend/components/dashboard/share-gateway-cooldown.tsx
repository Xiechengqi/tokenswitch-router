import * as React from "react";
import type { MessageKey } from "@/lib/i18n";
import { isAnswerDeferred } from "@/lib/model-routing-view";
import { SHARE_APP_LABELS } from "@/lib/share-app";
import type { ModelRouteCooldown, ModelRoutingApp } from "@/lib/types";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;

export function cooldownText(cooldown: ModelRouteCooldown, t: T) {
  const seconds = cooldown.remainingSecs;
  if (seconds <= 0) return isAnswerDeferred(cooldown) ? "" : t("modelHub.cooldown.probe");
  if (seconds < 60) return t("modelHub.cooldown.seconds", { n: seconds });
  return t("modelHub.cooldown.minutes", { n: Math.ceil(seconds / 60) });
}

function reason(item: ModelRouteCooldown, t: T) {
  if (item.scope === "route") return t("gateway.limit.route");
  if (item.reason === "offline") return t("gateway.limit.offline");
  if (item.reason === "unauthorized") return t("gateway.limit.auth");
  if (item.reason !== "rate_limited") return t("gateway.limit.account");
  const window = item.window === "both" ? "5h + 7d" : item.window;
  return [t("gateway.limit.rate"), window].filter(Boolean).join(" ");
}

/** Account cooldowns repeat once per matching saved rule. Show a single
 * notice per protocol and scope, with the longest remaining wait. */
export function ShareGatewayCooldown({ items, app, t }: {
  items?: ModelRouteCooldown[];
  app?: ModelRoutingApp;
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
        <p key={key} className="flex flex-wrap items-baseline gap-x-1.5 tabular-nums">
          <span className="font-medium">{t("gateway.limit.gateway", { app: SHARE_APP_LABELS[item.appType] })}</span>
          <span>{reason(item, t)}</span>
          <span>{cooldownText(item, t)}</span>
        </p>
      ))}
      {app && <p>{t("gateway.limit.hint")}</p>}
    </div>
  );
}
