"use client";

// Left side of the gateway: the selected tools and where their requests go.
import * as React from "react";
import { Layers } from "lucide-react";
import { AgentLogo } from "@/components/common/agent-logo";
import type { MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, DEFAULT_MODEL_ROUTING_LAYER, moveModelRouteTarget, type ModelRoutingLayer } from "@/lib/model-routing";
import { TRAFFIC_WINDOW_MS } from "@/lib/model-routing-traffic";
import { shareDisplayName, type gatewayToolList, type ProtocolOutlet } from "@/lib/model-routing-view";
import type { AgentKey } from "@/lib/types";
import { cn } from "@/lib/utils";
import { ModelHubOption } from "./model-hub-share-options";
import { ModelHubSort, useModelHubSortable } from "./model-hub-sort";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export type ToolRequestStats = { count: number; live: boolean };
type Requests = Partial<Record<ModelRoutingLayer, ToolRequestStats>>;
const minutes = TRAFFIC_WINDOW_MS / 60_000;

export function modelHubLayerName(layer: ModelRoutingLayer, t: T) {
  return layer === DEFAULT_MODEL_ROUTING_LAYER ? t("gateway.tools.default") : AGENT_DISPLAY_NAMES[layer];
}

export function ModelHubLayerLogo({ layer, size = "md" }: { layer: ModelRoutingLayer | null; size?: "sm" | "md" }) {
  const mark = size === "sm" ? "size-3.5" : "size-[1.125rem]";
  return (
    <span aria-hidden className={cn("grid shrink-0 place-items-center border border-slate-200 bg-white",
      size === "sm" ? "size-6 rounded-md" : "size-8 rounded-lg")}>
      {!layer || layer === DEFAULT_MODEL_ROUTING_LAYER
        ? <Layers className={cn(mark, layer ? "text-slate-700" : "text-slate-400")} />
        : <AgentLogo agentKey={layer} decorative className={cn(mark, "text-slate-900")} />}
    </span>
  );
}

/** One line for a tool: the Shares its APIs use now, or what is wrong. */
export function toolSummary(layer: ModelRoutingLayer, outlets: ProtocolOutlet[], t: T): { text: string; tone: "" | "warn" | "bad" } {
  if (outlets.every(outlet => !outlet.rules.length)) {
    return { text: t(layer === DEFAULT_MODEL_ROUTING_LAYER ? "gateway.tools.noRules" : "gateway.tools.waitsDefault"), tone: "" };
  }
  const routed = outlets.filter(outlet => outlet.wildcard);
  if (!routed.length) return { text: t("gateway.tools.exactOnly"), tone: "" };
  if (routed.every(outlet => outlet.allExhausted)) return { text: t("gateway.quota.used"), tone: "warn" };
  if (routed.every(outlet => !outlet.ready)) {
    if (routed.some(outlet => outlet.lastResort)) return { text: t("gateway.tools.lastResort"), tone: "warn" };
    return { text: t("gateway.tools.noneReady"), tone: "bad" };
  }
  if (routed.length === 1) {
    const [only] = routed;
    if (only.balanced && only.ready > 1) return { text: t("gateway.tools.balanced", { count: only.ready }), tone: "" };
    const name = shareDisplayName(only.current!.share, only.current!.shareId);
    return only.current === only.targets[0] || only.balanced
      ? { text: name, tone: "" } : { text: t("gateway.tools.fallback", { name }), tone: "warn" };
  }
  const names = routed.flatMap(outlet => outlet.current ? [shareDisplayName(outlet.current.share, outlet.current.shareId)] : []);
  return { text: [...new Set(names)].join(" · "), tone: routed.some(outlet => !outlet.ready) ? "warn" : "" };
}

export function ModelHubToolOptions({ options, requests, onToggle, t }: {
  options: ReturnType<typeof gatewayToolList>["options"]; requests: Requests; onToggle: (key: AgentKey) => void; t: T;
}) {
  return <div role="group" aria-label={t("gateway.tools.addTitle")} className="min-h-0 flex-1 overflow-y-auto p-1.5">
    {options.map(({ key, checked, locked }) => {
      const count = requests[key]?.count;
      return <ModelHubOption key={key} checked={checked} disabled={locked} onClick={() => onToggle(key)}>
        <AgentLogo agentKey={key} decorative className="size-4" />
        <span className="grid min-w-0 gap-0.5">
          <span className="text-[13px] font-medium text-slate-900">{AGENT_DISPLAY_NAMES[key]}</span>
          {count ? <span className="text-xs tabular-nums text-slate-600">{t("gateway.tools.countTitle", { count, minutes })}</span> : null}
        </span>
        {locked ? <span className="text-xs text-slate-600">{t("gateway.tools.locked")}</span> : null}
      </ModelHubOption>;
    })}
  </div>;
}

function SortableTool({ id, label, index, total, onMove, children }: {
  id: AgentKey; label: string; index: number; total: number; onMove: (from: number, to: number) => void;
  children: (onPointerDown: React.PointerEventHandler) => React.ReactNode;
}) {
  const sort = useModelHubSortable({ id, label, index, total, onMove, compact: true });
  return <li {...sort.row}>{sort.handle}{children(sort.onPointerDown)}</li>;
}

export function ModelHubToolList({ layers, value, outlets, requests, onSelect, addTool, onReorder, t }: {
  layers: ModelRoutingLayer[];
  value: ModelRoutingLayer;
  outlets: (layer: ModelRoutingLayer) => ProtocolOutlet[];
  requests: Requests;
  onSelect: (layer: ModelRoutingLayer) => void;
  addTool?: React.ReactNode;
  onReorder?: (keys: AgentKey[]) => void;
  t: T;
}) {
  const tools = layers.filter(layer => layer !== DEFAULT_MODEL_ROUTING_LAYER);
  const row = (layer: ModelRoutingLayer, onPointerDown?: React.PointerEventHandler) => {
    const on = layer === value;
    const own = outlets(layer);
    const summary = toolSummary(layer, own, t);
    const separate = own.filter(outlet => !outlet.inherited).length;
    const stats = requests[layer];
    return (
      <button type="button" aria-current={on || undefined} onClick={() => onSelect(layer)} onPointerDown={onPointerDown}
        className={cn("grid min-h-14 w-full grid-cols-[2rem_minmax(0,1fr)_auto] items-center gap-2 rounded-lg px-2 py-2 text-left transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring max-md:min-h-16 motion-reduce:transition-none",
          onPointerDown && "cursor-inherit pl-5 pointer-coarse:pl-11",
          on ? "bg-sky-100 text-sky-800" : "bg-white text-slate-900 hover:bg-slate-50")}>
        <ModelHubLayerLogo layer={layer} />
        <span className="grid min-w-0">
          <span className="truncate text-[13px] font-semibold">{modelHubLayerName(layer, t)}</span>
          <span className={cn("truncate text-xs", summary.tone === "bad" ? "text-rose-700" : summary.tone === "warn" ? "text-amber-700"
            : on ? "text-sky-800" : "text-slate-500")}>{summary.text}</span>
        </span>
        <span className="grid justify-items-end gap-0.5 whitespace-nowrap text-[11px] text-slate-500">
          {layer === DEFAULT_MODEL_ROUTING_LAYER ? null : separate
            ? <span className="font-medium text-sky-800">{separate < own.length
              ? t("gateway.tools.ownSome", { count: separate, total: own.length }) : t("gateway.tools.own")}</span>
            : <span>{t("gateway.tools.inherited")}</span>}
          {stats?.count ? <span className="inline-flex items-center gap-1.5 tabular-nums" title={t("gateway.tools.countTitle", { count: stats.count, minutes })}>
            <span aria-hidden className={cn("model-route-dot", stats.live ? "bg-primary model-route-dot-live" : "bg-slate-300")} />
            {t("gateway.tools.count", { count: stats.count })}
          </span> : null}
        </span>
      </button>
    );
  };
  return (
    <nav aria-label={t("gateway.tools.label")} className="grid min-w-0 content-start gap-0.5 p-2.5">
      <ul className="grid min-w-0"><li>{row(DEFAULT_MODEL_ROUTING_LAYER)}</li></ul>
      {tools.length || addTool ? <>
        <div className="flex min-w-0 items-center justify-between gap-2 px-2 pb-1 pt-2">
          <h2 className="text-xs font-semibold uppercase tracking-wide text-slate-500">{t("gateway.tools.heading")}</h2>
          {addTool}
        </div>
        <ModelHubSort ids={tools} names={tools.map(key => AGENT_DISPLAY_NAMES[key])} t={t}
          onMove={(from, to) => {
            onReorder?.(moveModelRouteTarget(tools, from, to));
            return !!onReorder;
          }}>
          {onMove => <ul className="grid min-w-0 gap-0.5">
            {tools.map((id, index) => <SortableTool key={id} id={id} label={t("gateway.queue.drag", { name: AGENT_DISPLAY_NAMES[id] })}
              index={index} total={tools.length} onMove={onMove}>
              {onPointerDown => row(id, onPointerDown)}
            </SortableTool>)}
          </ul>}
        </ModelHubSort>
      </> : null}
    </nav>
  );
}
