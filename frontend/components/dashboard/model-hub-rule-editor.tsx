"use client";

// Hallmark · component: rule editor · modern-minimal · existing Router tokens
// Pre-emit critique: P4 H4 E4 S5 R5 V4. Keyboard actions complement dragging.
import * as React from "react";
import { Clock3, Trash2 } from "lucide-react";
import { SharePoolPicker, type PickerAction } from "./model-hub-share-picker";
import { modelRouteStrategy, modelRouteTargets, type DraftModelRoute } from "@/lib/model-routing";
import type { ModelRouteCooldown, ModelRouteStrategy, ModelRoutingApp, UserModelRoutingShare } from "@/lib/types";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import type { ShareRouteTraffic } from "@/lib/model-routing-traffic";

export function modelRouteEditorId(clientId: string) { return `model-route-${encodeURIComponent(clientId)}`; }
export function ModelHubRuleEditor({ kind, position = 1, route, app, appLabel, shares, disabled, addBlockedReason, duplicate = false, traffic, cooldowns, onAction, onTargets, onStrategy, onModel, onRemove, locale, t }: {
  /** Fixed by the slot that renders the row, never inferred from its value:
   * an exact row whose draft model is `*` must keep its input and delete button. */
  kind: "default" | "exact"; position?: number;
  route?: DraftModelRoute | null; app: ModelRoutingApp; appLabel: string; shares: UserModelRoutingShare[];
  disabled: boolean; addBlockedReason?: string; duplicate?: boolean; traffic?: Map<string, ShareRouteTraffic>;
  /** Saved-route breaker state for this rule, from the last profile load. */
  cooldowns?: ModelRouteCooldown[];
  onAction: (action: PickerAction) => boolean;
  onTargets: (ids: string[]) => void; onStrategy?: (strategy: ModelRouteStrategy) => void;
  onModel?: (model: string) => void; onRemove?: () => void;
  locale: AppLocale; t: (key: MessageKey, params?: Record<string, string | number>) => string;
}) {
  const errorId = React.useId();
  const exact = kind === "exact" && !!route;
  const ruleLabel = kind === "default" ? t("modelHub.passthrough") : route?.requestedModel.trim() || t("modelHub.unnamedRule", { order: position });
  return <section id={modelRouteEditorId(route?.clientId || `default:${app}`)} tabIndex={-1}
    className="grid min-w-0 gap-3 rounded-lg focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring"
    aria-label={`${appLabel} · ${ruleLabel}`}>
    {exact ? <div className="flex min-w-0 items-end gap-2">
      <label className="grid min-w-0 flex-1 gap-1.5 font-mono text-[11px] uppercase tracking-[0.12em] text-muted-foreground">
        {t("modelHub.model")}
        <input value={route.requestedModel} disabled={disabled} aria-required="true"
          aria-invalid={duplicate || !route.requestedModel.trim() || !route.targetShareId ? true : undefined} aria-describedby={errorId}
          onChange={event => onModel?.(Array.from(event.target.value).slice(0, 200).join(""))}
          className="h-11 min-w-0 rounded-lg border border-input bg-card px-3 font-mono text-sm normal-case tracking-normal text-foreground transition-colors duration-200 placeholder:text-muted-foreground/50 hover:border-primary/30 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring aria-[invalid=true]:border-red-300 disabled:opacity-50"
          placeholder={t("modelHub.modelPlaceholder")} />
      </label>
      {/* Native control, like the Transfer list: @heroui/react is ESM-only and
          would stop the server-rendered editor tests from loading under tsx. */}
      <button type="button" disabled={disabled} aria-label={t("modelHub.removeRoute")} onClick={onRemove}
        className="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-lg text-danger transition-colors duration-200 hover:bg-red-50 active:bg-red-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring disabled:cursor-not-allowed disabled:opacity-40">
        <Trash2 className="size-4" aria-hidden />
      </button>
    </div> : null}
    <SharePoolPicker shares={shares} selected={modelRouteTargets(route)} app={app} routeKey={route?.clientId || `default:${app}`}
      disabled={disabled} addBlockedReason={addBlockedReason} traffic={traffic} onChange={onTargets} onAction={onAction} locale={locale} t={t} />
    {route && onStrategy && modelRouteTargets(route).length > 1
      ? <RouteStrategyToggle value={modelRouteStrategy(route)} disabled={disabled} onChange={onStrategy} t={t} /> : null}
    {route && cooldowns?.length ? <RouteCooldowns cooldowns={cooldowns} targets={modelRouteTargets(route)} shares={shares} t={t} /> : null}
    <p id={errorId} className="text-xs text-danger empty:hidden" role="status">{duplicate ? t("modelHub.validationDuplicate") : exact && (!route.requestedModel.trim() || !route.targetShareId) ? t("modelHub.validationRequired") : ""}</p>
  </section>;
}

const STRATEGIES: Array<{ value: ModelRouteStrategy; label: MessageKey; hint: MessageKey }> = [
  { value: "priority", label: "modelHub.strategy.priority", hint: "modelHub.strategy.priorityHint" },
  { value: "balanced", label: "modelHub.strategy.balanced", hint: "modelHub.strategy.balancedHint" },
];

/** How new client sessions pick a target. Same chips as the Share filters. */
function RouteStrategyToggle({ value, disabled, onChange, t }: {
  value: ModelRouteStrategy; disabled: boolean; onChange: (strategy: ModelRouteStrategy) => void;
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
}) {
  const hintId = React.useId();
  const current = STRATEGIES.find(item => item.value === value) || STRATEGIES[0];
  return <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1.5">
    <div role="group" aria-label={t("modelHub.strategy.label")} aria-describedby={hintId} className="flex shrink-0 items-center gap-1">
      {STRATEGIES.map(item => {
        const on = item.value === value;
        return <button key={item.value} type="button" aria-pressed={on} disabled={disabled}
          onClick={() => { if (!on) onChange(item.value); }}
          className={`inline-flex h-9 shrink-0 items-center rounded-lg px-2.5 text-xs transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50 ${
            on ? "bg-sky-100 font-semibold text-sky-800" : "bg-slate-100 font-medium text-slate-600 hover:bg-slate-200 hover:text-slate-900"}`}>
          {t(item.label)}
        </button>;
      })}
    </div>
    <p id={hintId} className="min-w-0 flex-1 basis-48 text-xs leading-5 text-slate-500">{t(current.hint)}</p>
  </div>;
}

function cooldownText(seconds: number, t: (key: MessageKey, params?: Record<string, string | number>) => string) {
  if (seconds <= 0) return t("modelHub.cooldown.probe");
  if (seconds < 60) return t("modelHub.cooldown.seconds", { n: seconds });
  return t("modelHub.cooldown.minutes", { n: Math.ceil(seconds / 60) });
}

/** Targets the failover breaker is skipping, as of the last refresh. */
function RouteCooldowns({ cooldowns, targets, shares, t }: {
  cooldowns: ModelRouteCooldown[]; targets: string[]; shares: UserModelRoutingShare[];
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
}) {
  const shown = cooldowns.filter(item => targets.includes(item.targetShareId));
  if (!shown.length) return null;
  return <ul className="grid min-w-0 gap-1" aria-label={t("modelHub.cooldown.label")}>
    {shown.map(item => {
      const name = shares.find(share => share.shareId === item.targetShareId)?.shareName || item.targetShareId;
      return <li key={item.targetShareId} className="flex min-w-0 items-center gap-1.5 text-xs text-amber-700">
        <Clock3 className="size-3.5 shrink-0" aria-hidden />
        <span className="min-w-0 truncate font-medium">{name}</span>
        <span className="shrink-0 tabular-nums">
          {t(item.scope === "account" ? "modelHub.cooldown.account" : "modelHub.cooldown.route")} · {cooldownText(item.remainingSecs, t)}
        </span>
      </li>;
    })}
  </ul>;
}
