"use client";

import * as React from "react";
import { muted, modelName, Provider, providerName, useWords, type Words } from "./common";
import { band, flowLayout, throughNode, type FlowNode, type Names, type Overview } from "./route-model";

/** What the request list is narrowed to. Only the first three stand in the diagram. */
export type Target = { kind: FlowNode["kind"] | "account" | "buyer" | "session"; id: string; name?: string };

const COLUMNS =
  "grid-cols-[minmax(0,28fr)_minmax(0,9fr)_minmax(0,28fr)_minmax(0,9fr)_minmax(0,28fr)] sm:grid-cols-[minmax(0,22fr)_minmax(0,17fr)_minmax(0,22fr)_minmax(0,17fr)_minmax(0,22fr)]";

export function pickName(w: Words, names: Names, { kind, id, name }: Target) {
  if (kind === "model") return modelName(id);
  if (kind === "supplier") return providerName(id, w);
  if (kind === "session") return w("会话 ", "Conversation ") + id.slice(0, 6);
  return name ?? names[id] ?? id.slice(0, 8);
}

/** Where attempts went: models to suppliers to Shares. Choosing a node filters the page around it. */
export function RouteFlow({
  data,
  names,
  picked,
  pick,
}: {
  data: { flows: Overview["flows"]; refused: Overview["refused"] };
  names: Names;
  picked?: Target;
  pick: (next?: Target) => void;
}) {
  const w = useWords();
  const [hover, setHover] = React.useState<string>();
  const layout = React.useMemo(() => flowLayout(data.flows, data.refused), [data.flows, data.refused]);
  const keyOf = (n: Target) => n.kind + ":" + n.id;
  const wanted = hover ?? (picked && keyOf(picked));
  const at = layout.nodes.findIndex((n) => keyOf(n) === wanted);
  const lit = at < 0 ? undefined : throughNode(layout, at);
  const count = (n: number) => n.toLocaleString();
  const label = (n: FlowNode) => (n.id ? pickName(w, names, n) : w(`其他 ${n.folded} 个`, `${n.folded} more`));
  const summary = (n: FlowNode) =>
    [
      label(n),
      count(n.attempts) + w(" 次", n.attempts === 1 ? " attempt" : " attempts"),
      n.failed ? w("失败 ", "failed ") + count(n.failed) : "",
      n.refused ? w("未接单 ", "refused ") + count(n.refused) : "",
      n.active ? w("进行中 ", "active ") + count(n.active) : "",
    ]
      .filter(Boolean)
      .join(" · ");
  const column = (kind: FlowNode["kind"]) =>
    layout.nodes.map((n, i) => {
      if (n.kind !== kind) return null;
      const chosen = !!picked && keyOf(picked) === keyOf(n);
      const box =
        "absolute inset-x-0 flex min-w-0 flex-col justify-center overflow-hidden rounded-lg border px-1.5 text-left text-xs leading-4 outline-none transition-[opacity,background-color,border-color] motion-reduce:transition-none sm:px-2.5 " +
        (chosen ? "border-sky-300 bg-sky-100 " : "border-slate-300 bg-white ") +
        (lit && !lit.nodes.has(i) ? "opacity-35 " : "");
      const content = (
        <>
          <span className="flex min-w-0 items-center gap-1.5">
            {kind === "supplier" && n.id ? (
              <span className="shrink-0 max-sm:hidden">
                <Provider id={n.id} logoOnly />
              </span>
            ) : null}
            <span className={"min-w-0 truncate font-medium " + (chosen ? "text-sky-800" : "text-slate-900")}>
              {label(n)}
            </span>
            {n.active ? (
              <span
                aria-hidden
                className="ml-auto size-2 shrink-0 animate-pulse rounded-full bg-sky-600 motion-reduce:animate-none"
              />
            ) : null}
          </span>
          <span className="flex min-w-0 gap-1.5 overflow-hidden whitespace-nowrap text-[11px] tabular-nums text-slate-600">
            {n.attempts || !n.refused ? <span>{count(n.attempts)}</span> : null}
            {n.failed ? (
              <span className="text-rose-700">
                <span className="max-sm:hidden">{w("失败 ", "Failed ")}</span>
                <span aria-hidden className="sm:hidden">
                  ✕
                </span>
                {count(n.failed)}
              </span>
            ) : null}
            {n.refused ? (
              <span className="truncate text-amber-800">
                <span className="max-sm:hidden">{w("未接 ", "Refused ")}</span>
                <span aria-hidden className="sm:hidden">
                  ⊘
                </span>
                {count(n.refused)}
              </span>
            ) : null}
          </span>
        </>
      );
      const style = { top: n.y, height: n.height };
      // The rest has no single id to filter by.
      return n.id ? (
        <button
          key={n.kind + n.id}
          type="button"
          aria-pressed={chosen}
          aria-label={summary(n)}
          title={summary(n)}
          style={style}
          className={
            box + "hover:border-slate-400 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          }
          onPointerEnter={(e) => e.pointerType === "mouse" && setHover(keyOf(n))}
          onPointerLeave={() => setHover(undefined)}
          onClick={() => pick(chosen ? undefined : { kind: n.kind, id: n.id })}
        >
          {content}
        </button>
      ) : (
        <span key={n.kind} title={summary(n)} style={style} className={box + "bg-slate-50"}>
          {content}
        </span>
      );
    });
  const bands = (from: FlowNode["kind"]) => (
    <svg
      aria-hidden
      viewBox={`0 0 1 ${layout.height}`}
      preserveAspectRatio="none"
      // Out of the grid, or its own aspect ratio would set the row height.
      className="absolute inset-0 size-full"
    >
      {layout.links.map((l) => {
        if (layout.nodes[l.from].kind !== from) return null;
        const good = l.width - l.failedWidth;
        return (
          <g
            key={l.from + ">" + l.to}
            className={
              "transition-opacity motion-reduce:transition-none" + (lit && !lit.links.has(l) ? " opacity-20" : "")
            }
          >
            {l.failed < l.attempts ? (
              <path d={band(l.y0 - l.failedWidth / 2, l.y1 - l.failedWidth / 2, good)} className="fill-sky-200" />
            ) : null}
            {l.failed ? (
              <path d={band(l.y0 + good / 2, l.y1 + good / 2, l.failedWidth)} className="fill-rose-400" />
            ) : null}
            {l.active ? (
              <path
                d={`M0 ${l.y0}C.5 ${l.y0} .5 ${l.y1} 1 ${l.y1}`}
                vectorEffect="non-scaling-stroke"
                strokeDasharray="3 9"
                strokeWidth={2}
                strokeLinecap="round"
                className="fill-none stroke-sky-600 motion-reduce:hidden"
              >
                <animate attributeName="stroke-dashoffset" from="12" to="0" dur="0.8s" repeatCount="indefinite" />
              </path>
            ) : null}
          </g>
        );
      })}
    </svg>
  );
  const key = "inline-flex items-center gap-1.5";
  return (
    <figure className="grid min-w-0 gap-2 rounded-xl border border-slate-300 bg-white p-3 sm:p-4">
      <div aria-hidden className={"grid text-[11px] text-slate-500 " + COLUMNS}>
        <span>{w("模型", "Model")}</span>
        <span />
        <span>{w("供应商", "Supplier")}</span>
        <span />
        <span>Share</span>
      </div>
      <div
        role="group"
        aria-label={w("请求流向，点选一项可筛选", "Request flow. Choose an item to filter.")}
        className={"grid min-w-0 grid-rows-1 " + COLUMNS}
        style={{ height: layout.height }}
      >
        <div className="relative">{column("model")}</div>
        <div className="relative">{bands("model")}</div>
        <div className="relative">{column("supplier")}</div>
        <div className="relative">{bands("supplier")}</div>
        <div className="relative">{column("share")}</div>
      </div>
      <figcaption className={"flex flex-wrap gap-x-4 gap-y-1 pt-1 " + muted}>
        <span className={key}>
          <span aria-hidden className="h-2 w-4 rounded-sm bg-sky-200" />
          {w("正常", "Served")}
        </span>
        <span className={key}>
          <span aria-hidden className="h-2 w-4 rounded-sm bg-rose-400" />
          {w("失败", "Failed")}
        </span>
        <span className={key + " sm:hidden"}>
          <span aria-hidden className="text-amber-800">
            ⊘
          </span>
          {w("未接单", "Refused")}
        </span>
        <span className={key}>
          <span aria-hidden className="size-2 rounded-full bg-sky-600" />
          {w("进行中", "In progress")}
        </span>
        <span>{w("宽度按尝试次数，换池的请求每次都算", "Width counts every attempt, retries included")}</span>
      </figcaption>
    </figure>
  );
}
