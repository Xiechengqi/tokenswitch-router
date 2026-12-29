"use client";

// One rule's Shares in failover order. Drag a row by its handle, or focus the
// handle and press the arrow keys; pressing a rank moves that Share to the top.
import * as React from "react";
import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { MotionConfig, motion } from "motion/react";
import { GripVertical, X } from "lucide-react";
import { MarketProviderLogos } from "@/components/dashboard/share-market/market-share-identity";
import { shareDailyHref } from "@/lib/dashboard-nav";
import type { AppLocale, MessageKey } from "@/lib/i18n";
import { modelRouteDragAnnouncements, modelRoutingShareAccountView } from "@/lib/model-routing";
import type { ShareRouteTraffic } from "@/lib/model-routing-traffic";
import { fixedAnswerModel, isAnswerDeferred, myQuotaMeter, quotaMeters, shareCapability, shareDisplayName, type RouteTargetView } from "@/lib/model-routing-view";
import { formatQuotaTime } from "@/lib/share-value-quota";
import type { ModelRoutingApp, UserModelRoutingShare } from "@/lib/types";
import { cooldownText } from "./share-gateway-cooldown";
import { useBuddyCreditClock } from "@/lib/use-buddy-credit-clock";
import { cn } from "@/lib/utils";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export type QueueAction = { kind: "append_targets" | "remove_targets"; shareIds: string[] }
  | { kind: "move_target"; from: number; to: number };

const focusRing = "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring";
const iconButton = cn("inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-slate-500 transition-colors duration-200 disabled:cursor-not-allowed disabled:opacity-40 pointer-coarse:size-11", focusRing);
const LAYOUT_TRANSITION = { layout: { duration: 0.28, ease: [0.16, 1, 0.3, 1] as const } };
const LOW_QUOTA = 20;

/** Why a target is passed over, as a clause: "account limited, retry in 9 min". */
export function targetReason(target: RouteTargetView, t: T) {
  if (target.state === "exhausted") return t("gateway.quota.used");
  if (target.cooldown) {
    const key: MessageKey = isAnswerDeferred(target.cooldown) ? `gateway.reason.${target.cooldown.reason}`
      : target.cooldown.scope === "account" ? "gateway.reason.account" : "gateway.reason.route";
    return t(key, { when: cooldownText(target.cooldown, t) });
  }
  return t(target.state === "offline" ? "gateway.reason.offline" : "gateway.reason.unavailable");
}

export function QuotaStatus({ quota, locale, t }: { quota: NonNullable<UserModelRoutingShare["myQuota"]>; locale?: AppLocale; t: T }) {
  return <span className="text-amber-800">
    {locale ? t("gateway.quota.usedUntil", { time: formatQuotaTime(quota.resetsAtMs, locale, "short") }) : t("gateway.quota.used")}
    <a href={shareDailyHref("mine", quota.subscriptionId)}
      className={cn("ml-1 inline-block rounded font-medium text-primary hover:underline", focusRing)}>{t("gateway.quota.increase")}</a>
  </span>;
}

function Meter({ label, value, title, remaining, low }: { label: string; value: string; title: string; remaining: number; low: boolean }) {
  return <span className="grid min-w-0 gap-1 text-[11px] text-slate-500" title={title}>
    <span className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-1.5">
      <span className="truncate">{label}</span>
      <span className={cn("font-medium tabular-nums", low ? "text-amber-700" : "text-slate-600")}>{value}</span>
    </span>
    <span aria-hidden className="h-1 overflow-hidden rounded-full bg-slate-200">
      <span className={cn("block h-full rounded-full", low ? "bg-amber-500" : "bg-sky-400")} style={{ width: `${remaining}%` }} />
    </span>
  </span>;
}

export function ShareQuotaMeters({ target, app, locale, t }: { target: RouteTargetView; app: ModelRoutingApp; locale: AppLocale; t: T }) {
  const quota = target.share?.myQuota;
  const daily = myQuotaMeter(quota);
  const meters = quotaMeters(shareCapability(target.share, app)?.quota, locale);
  if (!daily && !meters.length) return <span className="text-[11px] text-slate-400">{t("gateway.queue.noQuota")}</span>;
  return (
    <span className="grid min-w-0 grid-cols-[repeat(auto-fit,minmax(5.25rem,1fr))] gap-x-3.5 gap-y-1.5">
      {daily && quota ? <span className="col-span-full grid min-w-0 gap-1">
        <Meter label={t("gateway.quota.today")} title={t("gateway.quota.hint")} low={daily.low} remaining={daily.remaining}
          value={t("gateway.quota.left", { amount: daily.amount, limit: daily.limit })} />
        {quota.exhausted ? <span className="text-[11px] text-amber-700">
          {t("gateway.quota.reset", { time: formatQuotaTime(quota.resetsAtMs, locale, "short") })}
        </span> : null}
      </span> : null}
      {meters.map((meter, index) => <Meter key={`${meter.label}:${index}`} label={meter.label} remaining={meter.remaining} low={meter.remaining < LOW_QUOTA}
        value={t("gateway.queue.left", { percent: meter.remaining })}
        title={meter.resetsIn ? `${meter.label} · ${t("gateway.queue.resetsIn", { time: meter.resetsIn })}` : meter.label} />)}
    </span>
  );
}

type RowProps = {
  target: RouteTargetView; index: number; app: ModelRoutingApp; model: string; balanced: boolean; current: boolean;
  traffic?: ShareRouteTraffic; answering: boolean; locale: AppLocale; t: T;
};

function QueueRowBody({ target, index, app, model, balanced, current, traffic, answering, locale, t, handle, rank, remove, dragging = false }: RowProps & {
  handle?: React.ReactNode; rank?: React.ReactNode; remove?: React.ReactNode; dragging?: boolean;
}) {
  const { share, shareId, state } = target;
  const capability = shareCapability(share, app);
  useBuddyCreditClock([capability?.quota]);
  const name = shareDisplayName(share, shareId);
  const view = share ? modelRoutingShareAccountView(share, app, locale, {
    passthrough: t("dashboard.modelPolicyPassthrough"), unavailable: t("dashboard.providerUnavailable"), t,
  }) : null;
  const fixed = fixedAnswerModel(share, app, model);
  const provider = capability?.providerName || share?.providerIdentity?.displayName || "";
  const plan = capability?.quota?.plan || capability?.subscriptionLevel || "";
  // The account line stays in the tooltip, like every other Share summary.
  const tooltip = [name, view?.primaryLine, view?.identityLine, view?.modelsLine, [view?.healthLabel, view?.panelTitle].filter(Boolean).join(" — ")]
    .filter(line => line && line !== "-").join("\n");
  const unhealthy = state === "ready" && view?.healthState === "unavailable";
  const status = state === "exhausted" && share?.myQuota ? <QuotaStatus quota={share.myQuota} t={t} />
    : state !== "ready" ? isAnswerDeferred(target.cooldown) ? t(`gateway.queue.${target.cooldown.reason}`, { when: cooldownText(target.cooldown, t) })
    : target.cooldown ? cooldownText(target.cooldown, t) : targetReason(target, t)
    : answering ? t("gateway.queue.answering") : unhealthy ? t("gateway.queue.unhealthy")
      : current ? t("gateway.queue.current") : t("gateway.queue.ready");
  return (
    <div className={cn("grid min-h-[3.75rem] min-w-0 items-center gap-x-2.5 gap-y-2 rounded-lg border py-2 pr-1.5 transition-[border-color,background-color,box-shadow] duration-200",
      balanced
        ? "grid-cols-[minmax(0,1fr)_auto] pl-3.5 @2xl:grid-cols-[minmax(9.5rem,1.15fr)_minmax(0,1fr)_7rem_auto]"
        : "grid-cols-[2rem_1.75rem_minmax(0,1fr)_auto] pl-1 pointer-coarse:grid-cols-[2.75rem_1.75rem_minmax(0,1fr)_auto] @2xl:grid-cols-[2rem_1.75rem_minmax(9.5rem,1.15fr)_minmax(0,1fr)_7rem_auto]",
      state === "unavailable" ? "border-dashed border-rose-200 bg-rose-50/50"
        : state === "cooling" || state === "exhausted" ? "border-amber-300 bg-amber-50"
          : state === "offline" ? "border-slate-200 bg-slate-50"
            : current && !balanced ? "border-sky-300 bg-sky-50/50" : "border-slate-200 bg-white",
      dragging && "shadow-xl ring-1 ring-slate-300")}>
      {balanced ? null : handle ?? <span />}
      {balanced ? null : rank ?? <span className="text-center font-mono text-xs tabular-nums text-slate-500">
        <span aria-hidden>{index + 1}</span><span className="sr-only">{t("gateway.queue.position", { order: index + 1 })}</span>
      </span>}
      <span className="grid min-w-0 gap-0.5" title={tooltip}>
        <span className="flex min-w-0 items-center gap-2">
          {share ? <MarketProviderLogos source={share} size={16} /> : null}
          <strong className={cn("min-w-0 truncate font-mono text-[13px] font-medium", share ? "text-slate-900" : "text-slate-500 line-through decoration-slate-300")}>{name}</strong>
        </span>
        {provider || plan || fixed ? <span className={cn("text-xs text-slate-500", !fixed && "truncate")}>
          {[...new Set([provider, plan])].filter(Boolean).join(" · ")}
          {fixed ? <span className={cn(model !== "*" && "text-amber-700")}>{provider || plan ? " · " : ""}{t("gateway.queue.fixedModel", { model: fixed })}</span> : null}
        </span> : null}
      </span>
      {/* DOM order is reading order; the narrow layout only moves the button up. */}
      <span className={cn("row-start-2 min-w-0 @2xl:col-auto @2xl:row-auto", balanced ? "col-span-2" : "col-start-3 col-end-5")}>
        {share ? <ShareQuotaMeters target={target} app={app} locale={locale} t={t} /> : null}
      </span>
      <span className={cn("row-start-3 flex min-w-0 flex-wrap gap-x-3 gap-y-0.5 text-xs text-slate-600 @2xl:col-auto @2xl:row-auto @2xl:grid", balanced ? "col-span-2" : "col-start-3 col-end-5")}>
        <span className="inline-flex min-w-0 items-center gap-1.5">
          <span aria-hidden className={cn("model-route-dot shrink-0", state === "unavailable" ? "bg-rose-500" : state === "offline" ? "bg-slate-300"
            : state === "cooling" || state === "exhausted" || unhealthy ? "bg-amber-500" : answering ? "bg-primary model-route-dot-live" : "bg-emerald-500")} />
          <span className="min-w-0">{status}</span>
        </span>
        {traffic?.forwarded ? <span className="text-[11px] tabular-nums text-slate-500">
          {t("gateway.queue.forwarded", { count: traffic.forwarded })}
          {traffic.failed ? <span className="text-rose-700"> · {t("gateway.queue.failed", { count: traffic.failed })}</span> : null}
        </span> : null}
      </span>
      <span className="col-start-[-2] row-start-1 @2xl:col-auto @2xl:row-auto">{remove}</span>
    </div>
  );
}

function SortableRow({ id, disabled, onMove, removeButton, layoutKey, total, ...row }: RowProps & {
  id: string; disabled: boolean; layoutKey: string; total: number;
  onMove: (from: number, to: number) => void; removeButton: React.ReactNode;
}) {
  const { t, index, target } = row;
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id, disabled: disabled || row.balanced });
  const name = shareDisplayName(target.share, target.shareId);
  const { onKeyDown, ...pointer } = (listeners || {}) as { onKeyDown?: (event: React.KeyboardEvent) => void };
  return (
    <li ref={setNodeRef} style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cn("model-route-sortable min-w-0", isDragging && "relative z-10")}>
      <motion.div layout="position" layoutDependency={layoutKey} transition={LAYOUT_TRANSITION}>
        <QueueRowBody {...row} dragging={isDragging}
          handle={<button {...attributes} {...pointer} type="button" disabled={disabled}
            aria-label={t("gateway.queue.drag", { name })} title={t("gateway.queue.drag", { name })}
            onKeyDown={event => {
              // Arrow keys work straight away; Space still picks the row up.
              const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
              if (!step || isDragging) { onKeyDown?.(event); return; }
              event.preventDefault();
              if (index + step >= 0 && index + step < total) onMove(index, index + step);
            }}
            className={cn(iconButton, "touch-none cursor-grab hover:bg-slate-100 hover:text-slate-900 active:cursor-grabbing")}>
            <GripVertical className="size-4" aria-hidden />
          </button>}
          rank={index === 0 ? undefined : <button type="button" disabled={disabled} onClick={() => onMove(index, 0)}
            aria-label={`${t("gateway.queue.position", { order: index + 1 })} · ${t("gateway.queue.toTop", { name })}`} title={t("gateway.queue.toTop", { name })}
            className={cn("inline-flex h-8 w-7 items-center justify-center rounded-md font-mono text-xs tabular-nums text-slate-500 transition-colors duration-200 hover:bg-slate-100 hover:text-slate-900 disabled:cursor-not-allowed pointer-coarse:h-11", focusRing)}>
            {index + 1}
          </button>}
          remove={removeButton} />
      </motion.div>
    </li>
  );
}

export function ModelHubShareQueue({ routeKey, label, targets, app, model, balanced, readOnly = false, disabled = false, keepLast = false, traffic, answering, onAction, onEmptied, locale, t }: {
  routeKey: string; label: string; targets: RouteTargetView[]; app: ModelRoutingApp; model: string; balanced: boolean;
  /** Inherited rules: shown with live state, edited where they live. */
  readOnly?: boolean;
  disabled?: boolean;
  /** The last Share cannot be removed here (the rule itself can be deleted). */
  keepLast?: boolean;
  traffic?: Map<string, ShareRouteTraffic>;
  /** Shares answering a request of this rule right now. */
  answering?: ReadonlySet<string>;
  /** Returns whether the draft accepted the change. */
  onAction?: (action: QueueAction) => boolean;
  /** Called after the last row was removed, to move focus on. */
  onEmptied?: () => void;
  locale: AppLocale; t: T;
}) {
  const [announcement, setAnnouncement] = React.useState("");
  const removeButtons = React.useRef(new Map<string, HTMLButtonElement>());
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }));
  const current = targets.find(target => target.state === "ready");
  const ids = targets.map(target => JSON.stringify([routeKey, target.shareId]));
  const names = targets.map(target => shareDisplayName(target.share, target.shareId));
  const row = (target: RouteTargetView, index: number): RowProps => ({
    target, index, app, model, balanced, current: target === current, traffic: traffic?.get(target.shareId),
    answering: !!answering?.has(target.shareId), locale, t,
  });
  if (readOnly) {
    return <ol className="@container grid min-w-0 gap-1.5" aria-label={label}>
      {targets.map((target, index) => <li key={target.shareId} className="min-w-0"><QueueRowBody {...row(target, index)} /></li>)}
    </ol>;
  }
  const move = (from: number, to: number) => {
    if (disabled || from === to || !onAction?.({ kind: "move_target", from, to })) return;
    setAnnouncement(t("modelHub.moved", { name: names[from], order: to + 1 }));
  };
  const remove = (index: number) => {
    const neighbor = targets[index + 1] || targets[index - 1];
    if (!onAction?.({ kind: "remove_targets", shareIds: [targets[index].shareId] })) return;
    setAnnouncement(t("modelHub.removedFromQueue", { name: names[index] }));
    requestAnimationFrame(() => neighbor ? removeButtons.current.get(neighbor.shareId)?.focus() : onEmptied?.());
  };
  return (
    <MotionConfig reducedMotion="user">
      <DndContext sensors={sensors} collisionDetection={closestCenter}
        onDragEnd={({ active, over }: DragEndEvent) => { if (over) move(ids.indexOf(String(active.id)), ids.indexOf(String(over.id))); }}
        accessibility={{ screenReaderInstructions: { draggable: t("modelHub.dragInstructions") }, announcements: modelRouteDragAnnouncements(ids, names, 1, t) }}>
        <SortableContext items={ids} strategy={verticalListSortingStrategy}>
          <ol className="@container grid min-w-0 gap-1.5" aria-label={label}>
            {targets.map((target, index) => <SortableRow key={ids[index]} id={ids[index]} disabled={disabled} layoutKey={ids.join("|")} total={targets.length}
              onMove={move} {...row(target, index)}
              removeButton={keepLast && targets.length === 1 ? <span className="block size-8" /> : <button type="button" disabled={disabled}
                data-model-route-target={target.shareId} onClick={() => remove(index)}
                ref={node => { if (node) removeButtons.current.set(target.shareId, node); else removeButtons.current.delete(target.shareId); }}
                aria-label={t("gateway.queue.remove", { name: names[index] })} title={t("gateway.queue.remove", { name: names[index] })}
                className={cn(iconButton, "hover:bg-rose-50 hover:text-rose-700")}>
                <X className="size-4" aria-hidden />
              </button>} />)}
          </ol>
        </SortableContext>
      </DndContext>
      <span className="sr-only" role="status">{announcement}</span>
    </MotionConfig>
  );
}
