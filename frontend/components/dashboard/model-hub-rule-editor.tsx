"use client";

// One rule: which model it is for, its Share queue and how new sessions pick
// from it. Collapsed, it still says where the requests go. HeroUI controls come
// in through `addShare`: @heroui/react cannot load in the static-markup tests.
import * as React from "react";
import { ChevronDown, ChevronRight, Plus, Trash2 } from "lucide-react";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { MAX_MODEL_ROUTE_TARGETS, modelRouteStrategy, type DraftModelRoute } from "@/lib/model-routing";
import type { ShareRouteTraffic } from "@/lib/model-routing-traffic";
import { isAnswerDeferred, shareDisplayName, type RouteTargetView, type RoutingProblem } from "@/lib/model-routing-view";
import type { ModelRouteStrategy } from "@/lib/types";
import { cn } from "@/lib/utils";
import { ModelHubShareQueue, QuotaStatus, targetReason, type QueueAction } from "./model-hub-share-queue";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export function modelRouteEditorId(clientId: string) { return `model-route-${encodeURIComponent(clientId)}`; }

const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";

export function ModelHubRuleEditor({ route, fallback, appLabel, targets, open, onToggle, readOnly = false, disabled = false, problem = null, traffic, answering, suggestions = [], addShare, onAction, onStrategy, onModel, onRemove, locale, t }: {
  route: DraftModelRoute;
  /** The "all other models" rule: no name to edit, and it keeps one Share. */
  fallback: boolean;
  appLabel: string; targets: RouteTargetView[];
  open: boolean; onToggle: () => void;
  readOnly?: boolean; disabled?: boolean;
  /** What stops this rule from being saved, once worth showing. */
  problem?: RoutingProblem["kind"] | null;
  traffic?: Map<string, ShareRouteTraffic>; answering?: ReadonlySet<string>;
  suggestions?: string[]; addShare?: React.ReactNode;
  onAction?: (action: QueueAction) => boolean; onStrategy?: (strategy: ModelRouteStrategy) => void;
  onModel?: (model: string) => void; onRemove?: () => void;
  locale: AppLocale; t: T;
}) {
  const noteId = React.useId();
  const section = React.useRef<HTMLElement>(null);
  const model = route.requestedModel.trim();
  const name = fallback ? t("gateway.rule.others") : model || t("gateway.rule.newExact");
  const balanced = modelRouteStrategy(route) === "balanced";
  const editable = !readOnly && !disabled;
  const modelProblem = problem && problem !== "target" ? t(`gateway.save.problem.${problem}`, { model }) : "";
  const shortened = targets.length > 4;
  const summary = shortened ? targets.slice(0, 3) : targets;
  const hint = targets.length < 2 ? targets.length ? t("gateway.queue.hintSingle") : ""
    : t(balanced ? "gateway.queue.hintBalanced" : "gateway.queue.hintPriority");
  return (
    <section ref={section} id={modelRouteEditorId(route.clientId)} tabIndex={-1} aria-label={`${appLabel} · ${name}`}
      className={cn("min-w-0 scroll-mt-28 rounded-xl border", focusRing,
        readOnly ? "border-slate-200 bg-slate-50" : problem ? "border-amber-300 bg-white" : "border-slate-300 bg-white")}>
      <div className="flex min-h-[3.25rem] items-center gap-1 pr-2">
        <h3 className="min-w-0 flex-1">
          <button type="button" aria-expanded={open} onClick={onToggle}
            className={cn("flex min-h-[3.25rem] w-full min-w-0 items-center gap-2.5 rounded-xl pl-3.5 pr-2 text-left", focusRing,
              !open && shortened && "max-sm:flex-wrap max-sm:gap-y-1 max-sm:py-2")}>
            <ChevronDown aria-hidden className={cn("size-4 shrink-0 text-slate-400 transition-transform duration-200 motion-reduce:transition-none", open && "rotate-180")} />
            {/* An open rule shows its model in the field below, so the heading does not repeat it. */}
            <span className={cn("min-w-0 truncate text-[13px] font-semibold text-slate-900 max-sm:flex-1", !fallback && model && (!open || readOnly) && "font-mono font-medium")}>
              {!fallback && open && !readOnly ? t("gateway.rule.exact") : name}
            </span>
            {open ? null : <span className={cn("ml-auto flex min-w-0 items-center gap-1.5 overflow-hidden text-xs text-slate-500",
              shortened ? "max-sm:basis-full max-sm:pl-6" : "max-sm:hidden")}>
              {summary.length ? summary.map((target, index) => <React.Fragment key={target.shareId}>
                {index ? balanced ? <Plus className="size-3 shrink-0" aria-hidden /> : <ChevronRight className="size-3 shrink-0" aria-hidden /> : null}
                <span className={cn("truncate font-mono", target.state === "exhausted" || isAnswerDeferred(target.cooldown) ? "text-amber-700" : target.state !== "ready" && "text-slate-400 line-through")}>{shareDisplayName(target.share, target.shareId)}</span>
              </React.Fragment>) : t("gateway.rule.noTargets")}
              {shortened ? <span className="shrink-0">{t("gateway.rule.totalShares", { count: targets.length })}</span> : null}
            </span>}
          </button>
        </h3>
        {readOnly || !onRemove ? null : <button type="button" disabled={!editable} onClick={onRemove}
          aria-label={t("gateway.rule.delete", { model: name })} title={t("gateway.rule.delete", { model: name })}
          className={cn("inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-slate-500 transition-colors duration-200 hover:bg-rose-50 hover:text-rose-700 disabled:cursor-not-allowed disabled:opacity-40 pointer-coarse:size-11", focusRing)}>
          <Trash2 className="size-4" aria-hidden />
        </button>}
      </div>
      {targets.map(target => {
        const { state, share, shareId } = target;
        const note = state === "exhausted" && share?.myQuota ? <QuotaStatus quota={share.myQuota} locale={locale} t={t} />
          : isAnswerDeferred(target.cooldown) ? targetReason(target, t) : null;
        return note ? <p key={shareId} className="px-3.5 pb-2 text-xs text-amber-800 [overflow-wrap:anywhere]">
          {targets.length > 1 ? <span className="mr-1 font-mono">{shareDisplayName(share, shareId)}</span> : null}
          {note}
        </p> : null;
      })}
      {open ? <div className="grid min-w-0 gap-3 px-3.5 pb-3.5 max-sm:px-2.5">
        {fallback || readOnly ? null : <div className="grid min-w-0 gap-2">
          <input value={route.requestedModel} disabled={disabled} aria-label={t("gateway.rule.modelLabel")} aria-required="true"
            aria-invalid={modelProblem ? true : undefined} aria-describedby={noteId} autoComplete="off" autoCapitalize="off" spellCheck={false}
            onChange={event => onModel?.(Array.from(event.target.value).slice(0, 200).join(""))}
            placeholder={t("gateway.rule.modelPlaceholder")}
            className="h-9 w-full min-w-0 rounded-lg border border-input bg-white px-3 font-mono text-[13px] text-slate-900 transition-colors duration-200 placeholder:font-sans placeholder:!text-slate-500 hover:border-slate-400 aria-[invalid=true]:border-amber-400 disabled:opacity-50 pointer-coarse:h-11 pointer-coarse:text-base" />
          {suggestions.length && (!model || modelProblem) ? <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <span className="text-xs text-slate-500">{t("gateway.rule.suggestions")}</span>
            {suggestions.map(item => <button key={item} type="button" disabled={disabled} onClick={() => {
              onModel?.(item);
              // The chips go away once a name is set; keep focus in the rule.
              section.current?.querySelector("input")?.focus();
            }} className={cn("inline-flex h-7 max-w-full items-center truncate rounded-md bg-slate-100 px-2 font-mono text-xs text-slate-600 transition-colors duration-200 hover:bg-slate-200 hover:text-slate-900 pointer-coarse:h-9", focusRing)}>{item}</button>)}
          </div> : null}
          <p id={noteId} role="status" className="text-xs text-amber-700 empty:hidden">{modelProblem}</p>
        </div>}
        {targets.length ? <ModelHubShareQueue routeKey={route.clientId} label={t("gateway.queue.label", { rule: name })} targets={targets} app={route.appType}
          model={model} balanced={balanced} readOnly={readOnly} disabled={disabled} keepLast={fallback} traffic={traffic} answering={answering}
          onAction={onAction} onEmptied={() => section.current?.querySelector<HTMLElement>("[data-model-route-add]")?.focus()} locale={locale} t={t} />
          : <p className="rounded-lg border border-dashed border-slate-300 px-4 py-5 text-center text-xs text-slate-500">{t("gateway.rule.noTargetsHint")}</p>}
        {readOnly ? null : <div className="flex min-w-0 flex-wrap items-center gap-x-3.5 gap-y-2.5">
          {addShare}
          {targets.length > 1 && onStrategy ? <div role="group" aria-label={t("modelHub.strategy.label")} className="inline-flex shrink-0 rounded-lg bg-slate-100 p-[3px]">
            {(["priority", "balanced"] as const).map(value => {
              const on = balanced === (value === "balanced");
              return <button key={value} type="button" aria-pressed={on} disabled={disabled} onClick={() => { if (!on) onStrategy(value); }}
                className={cn("h-9 rounded-md px-3 text-xs transition-colors duration-200 disabled:cursor-not-allowed pointer-coarse:h-11", focusRing,
                  on ? "bg-sky-100 font-semibold text-sky-800" : "font-medium text-slate-600 hover:text-slate-900")}>
                {t(value === "balanced" ? "modelHub.strategy.balanced" : "modelHub.strategy.priority")}
              </button>;
            })}
          </div> : null}
          {hint ? <p className="min-w-0 flex-1 basis-56 text-xs leading-5 text-slate-500">
            {hint}
            {targets.length >= MAX_MODEL_ROUTE_TARGETS ? <span className="block">{t("gateway.queue.hintFull", { max: MAX_MODEL_ROUTE_TARGETS })}</span> : null}
          </p> : null}
        </div>}
      </div> : null}
    </section>
  );
}
