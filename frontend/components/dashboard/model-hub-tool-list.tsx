"use client";

// Left side of the gateway: every tool, and where its requests go right now.
import * as React from "react";
import { Layers } from "lucide-react";
import { AgentLogo } from "@/components/common/agent-logo";
import type { MessageKey } from "@/lib/i18n";
import { AGENT_DISPLAY_NAMES, DEFAULT_MODEL_ROUTING_LAYER, type ModelRoutingLayer } from "@/lib/model-routing";
import { TRAFFIC_WINDOW_MS } from "@/lib/model-routing-traffic";
import { shareDisplayName, type ProtocolOutlet } from "@/lib/model-routing-view";
import { cn } from "@/lib/utils";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;
export type ToolRequestStats = { count: number; live: boolean };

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

export function ModelHubToolList({ layers, value, outlets, requests, onSelect, t }: {
  layers: ModelRoutingLayer[];
  value: ModelRoutingLayer;
  outlets: (layer: ModelRoutingLayer) => ProtocolOutlet[];
  requests: Partial<Record<ModelRoutingLayer, ToolRequestStats>>;
  onSelect: (layer: ModelRoutingLayer) => void;
  t: T;
}) {
  const minutes = TRAFFIC_WINDOW_MS / 60_000;
  const row = (layer: ModelRoutingLayer) => {
    const on = layer === value;
    const own = outlets(layer);
    const summary = toolSummary(layer, own, t);
    const separate = own.filter(outlet => !outlet.inherited).length;
    const stats = requests[layer];
    return (
      <li key={layer}>
        <button type="button" aria-current={on || undefined} onClick={() => onSelect(layer)}
          className={cn("grid min-h-14 w-full grid-cols-[2rem_minmax(0,1fr)_auto] items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring max-md:min-h-16",
            on ? "md:bg-sky-100 max-md:hover:bg-slate-50" : "hover:bg-slate-50")}>
          <ModelHubLayerLogo layer={layer} />
          <span className="grid min-w-0">
            <span className="truncate text-[13px] font-semibold text-slate-900">{modelHubLayerName(layer, t)}</span>
            <span className={cn("truncate text-xs", summary.tone === "bad" ? "text-rose-700" : summary.tone === "warn" ? "text-amber-700"
              : on ? "text-slate-500 md:text-sky-800" : "text-slate-500")}>{summary.text}</span>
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
      </li>
    );
  };
  return (
    <nav aria-label={t("gateway.tools.label")} className="grid min-w-0 content-start gap-0.5 p-2.5">
      <ul className="grid min-w-0">{row(DEFAULT_MODEL_ROUTING_LAYER)}</ul>
      {layers.length > 1 ? <>
        <h2 className="px-2.5 pb-1.5 pt-3 text-xs font-semibold uppercase tracking-wide text-slate-500">{t("gateway.tools.heading")}</h2>
        <ul className="grid min-w-0 gap-0.5">{layers.filter(layer => layer !== DEFAULT_MODEL_ROUTING_LAYER).map(row)}</ul>
      </> : null}
    </nav>
  );
}
