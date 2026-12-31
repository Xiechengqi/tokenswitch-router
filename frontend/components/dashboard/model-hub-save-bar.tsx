"use client";

// Pinned to the bottom while the draft differs from the saved rules: how much
// changed, what exactly, and the way to the rule that still blocks saving.
import * as React from "react";
import { Button } from "@heroui/react";
import { Check, Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import type { MessageKey } from "@/lib/i18n";
import { isWildcardModel, modelRouteTargets } from "@/lib/model-routing";
import type { RoutingEdit, RoutingProblem } from "@/lib/model-routing-view";
import { modelHubLayerName } from "./model-hub-tool-list";

type T = (key: MessageKey, params?: Record<string, string | number>) => string;

export function routingEditText(edit: RoutingEdit, protocol: string, shareName: (id: string) => string, t: T) {
  const place = `${modelHubLayerName(edit.layer, t)} › ${protocol}`;
  if (edit.kind !== "rule" || !edit.change) return { place, text: t(edit.kind === "own" ? "gateway.save.edit.own" : "gateway.save.edit.inherit") };
  const { kind, before, after } = edit.change;
  const route = (after || before)!;
  const model = isWildcardModel(route.requestedModel) ? t("gateway.rule.others") : route.requestedModel.trim() || t("gateway.rule.newExact");
  const queue = modelRouteTargets(after).map(shareName).join(" › ") || t("gateway.rule.noTargets");
  const text = kind === "added" ? t("gateway.save.edit.added", { queue })
    : kind === "removed" ? t("gateway.save.edit.removed")
      : kind === "model" ? t("gateway.save.edit.model", { before: before!.requestedModel })
        : kind === "strategy" ? t(after!.strategy === "balanced" ? "gateway.save.edit.balanced" : "gateway.save.edit.priority")
          : modelRouteTargets(after).length ? t("gateway.save.edit.targets", { queue }) : t("gateway.save.edit.targetsEmpty");
  return { place: `${place} › ${model}`, text };
}

/** Publishes the bar's height while it is wide enough to reach the chat
 * button, which reads it and moves out of the way. */
function useBottomBarHeightVar(ref: React.RefObject<HTMLElement | null>) {
  React.useEffect(() => {
    const node = ref.current;
    if (!node) return;
    const root = document.documentElement;
    const publish = () => {
      const reaches = window.innerWidth - node.getBoundingClientRect().right < 72;
      root.style.setProperty("--page-bottom-bar-h", reaches ? `${node.offsetHeight + 28}px` : "0px");
    };
    publish();
    const observer = new ResizeObserver(publish);
    observer.observe(node);
    window.addEventListener("resize", publish);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", publish);
      root.style.removeProperty("--page-bottom-bar-h");
    };
  }, [ref]);
}

export function ModelHubSaveBar({ edits, problem, error, conflict, busy, protocolLabel, shareName, onUndo, onUndoAll, onSave, onFix, onReload }: {
  edits: RoutingEdit[]; problem: RoutingProblem | null; error: string; conflict: boolean; busy: boolean;
  protocolLabel: (app: RoutingEdit["app"]) => string; shareName: (id: string) => string;
  onUndo: (edit: RoutingEdit) => void; onUndoAll: () => void; onSave: () => void; onFix: (problem: RoutingProblem) => void; onReload: () => void;
}) {
  const { t } = useLocaleText();
  const [open, setOpen] = React.useState(false);
  const listId = React.useId();
  const bar = React.useRef<HTMLElement>(null);
  useBottomBarHeightVar(bar);
  return (
    <div className="pointer-events-none app-bottom-bar fixed inset-x-0 lg:bottom-[calc(var(--app-footer-h,0px)+0.75rem)] z-30 flex justify-center px-4">
      <section ref={bar} aria-label={t("gateway.save.title", { count: edits.length })}
        className="pointer-events-auto w-full max-w-3xl overflow-hidden rounded-xl border border-slate-300 bg-white shadow-xl">
        {conflict ? <div role="alert" className="flex flex-wrap items-center gap-2 border-b border-amber-300 bg-amber-50 px-4 py-2.5 text-xs text-amber-800">
          <span className="min-w-0 flex-1 basis-56">{t("modelHub.remoteChanged")}</span>
          <Button size="sm" variant="outline" className="h-9" isDisabled={busy} onPress={onReload}>{t("common.reload")}</Button>
        </div> : null}
        {error ? <p role="alert" className="border-b border-rose-200 bg-rose-50 px-4 py-2.5 text-xs text-rose-700">{error}</p> : null}
        {open ? <ul id={listId} className="max-h-[min(15rem,40svh)] divide-y divide-slate-100 overflow-y-auto border-b border-slate-200 px-4">
          {edits.map(edit => {
            const { place, text } = routingEditText(edit, protocolLabel(edit.app), shareName, t);
            return <li key={edit.key} className="flex min-w-0 items-center gap-3 py-1.5">
              <span className="grid min-w-0 flex-1 text-[13px] text-slate-900 [overflow-wrap:anywhere]">
                <span className="text-xs text-slate-500">{place}</span>{text}
              </span>
              <Button size="sm" variant="ghost" className="h-9 shrink-0 pointer-coarse:h-11" isDisabled={busy || conflict} onPress={() => onUndo(edit)}
                aria-label={`${t("gateway.save.undo")} · ${place} · ${text}`}>{t("gateway.save.undo")}</Button>
            </li>;
          })}
        </ul> : null}
        <div className="flex flex-wrap items-center gap-2 py-2.5 pl-4 pr-2.5">
          <p className="grid min-w-0 flex-1 basis-52 text-[13px] font-semibold text-slate-900">
            {t("gateway.save.title", { count: edits.length })}
            {problem ? <span className="text-xs font-normal text-amber-700">
              {t(`gateway.save.problem.${problem.kind}`, { model: problemModel(edits, problem, t) })}{" "}
              <button type="button" onClick={() => onFix(problem)}
                className="rounded font-medium text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">{t("gateway.save.fix")}</button>
            </span> : <span className="text-xs font-normal text-slate-500">{t("gateway.save.hint")}</span>}
          </p>
          <div className="flex min-w-0 gap-2 max-sm:w-full max-sm:[&>*]:flex-1">
            <Button size="sm" variant="ghost" className="h-9 pointer-coarse:h-11" aria-expanded={open} aria-controls={open ? listId : undefined}
              onPress={() => setOpen(value => !value)}>{t(open ? "gateway.save.hide" : "gateway.save.show")}</Button>
            <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" isDisabled={busy} onPress={onUndoAll}>{t("gateway.save.undoAll")}</Button>
            <Button size="sm" variant="primary" className="h-9 pointer-coarse:h-11" isDisabled={busy || conflict || !!problem} onPress={onSave}>
              {busy ? <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden /> : <Check className="size-4" aria-hidden />}{t("common.save")}
            </Button>
          </div>
        </div>
      </section>
    </div>
  );
}

function problemModel(edits: RoutingEdit[], problem: RoutingProblem, t: T) {
  const change = edits.find(edit => edit.change?.clientId === problem.clientId)?.change;
  const model = (change?.after || change?.before)?.requestedModel.trim() || "";
  return isWildcardModel(model) && problem.kind !== "duplicate" ? t("gateway.rule.others") : model || t("gateway.rule.newExact");
}
