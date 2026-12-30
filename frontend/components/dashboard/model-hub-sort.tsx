"use client";

import * as React from "react";
import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { GripVertical } from "lucide-react";
import type { MessageKey } from "@/lib/i18n";
import { modelRouteDragAnnouncements } from "@/lib/model-routing";
import { cn } from "@/lib/utils";

type Move = (from: number, to: number) => void;

export function ModelHubSort({ ids, names, onMove, t, children }: {
  ids: string[]; names: string[]; onMove: (from: number, to: number) => boolean;
  t: (key: MessageKey, params?: Record<string, string | number>) => string;
  children: (move: Move) => React.ReactNode;
}) {
  const [announcement, announce] = React.useState("");
  const sensors = useSensors(useSensor(PointerSensor, {
    activationConstraint: { distance: 6 },
    // Only the handle forwards a touch, so it can start immediately.
    bypassActivationConstraint: ({ event }) => "pointerType" in event && event.pointerType === "touch",
  }), useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }));
  return <DndContext sensors={sensors} collisionDetection={closestCenter}
    onDragEnd={({ active, over }) => {
      const from = ids.indexOf(String(active.id)), to = over ? ids.indexOf(String(over.id)) : -1;
      if (from >= 0 && to >= 0 && from !== to) onMove(from, to);
    }}
    accessibility={{ screenReaderInstructions: { draggable: t("modelHub.dragInstructions") }, announcements: modelRouteDragAnnouncements(ids, names, 1, t) }}>
    <SortableContext items={ids} strategy={verticalListSortingStrategy}>
      {children((from, to) => {
        if (onMove(from, to)) announce(t("modelHub.moved", { name: names[from], order: to + 1 }));
      })}
    </SortableContext>
    <span className="sr-only" role="status">{announcement}</span>
  </DndContext>;
}

export function useModelHubSortable({ id, label, index, total, onMove, disabled = false, compact = false }: {
  id: string; label: string; index: number; total: number; onMove: Move; disabled?: boolean; compact?: boolean;
}) {
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } = useSortable({ id, disabled });
  // A tool's selection button is itself the row. Ignore controls inside a row.
  const onPointerDown = (event: React.PointerEvent) => {
    if (disabled || event.defaultPrevented || event.pointerType === "touch") return;
    const control = (event.target as Element).closest("button, a, input, textarea, select, label, [contenteditable], [role=button], [role=checkbox]");
    if (!control || control === event.currentTarget) listeners?.onPointerDown(event);
  };
  const handle = <button ref={setActivatorNodeRef} {...attributes} {...listeners} type="button" disabled={disabled}
    aria-label={label} title={label}
    onKeyDown={event => {
      const step = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
      if (!step || isDragging) { listeners?.onKeyDown(event); return; }
      event.preventDefault();
      if (index + step >= 0 && index + step < total) onMove(index, index + step);
    }}
    className={cn("inline-flex size-9 shrink-0 touch-none items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-100 hover:text-slate-900 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-40 pointer-coarse:size-11 motion-reduce:transition-none",
      isDragging ? "cursor-grabbing" : "cursor-grab active:cursor-grabbing",
      compact && "absolute inset-y-0 left-0 z-10 my-auto w-5 opacity-0 group-hover/sort:opacity-100 group-focus-within/sort:opacity-100 pointer-coarse:opacity-100")}>
    <GripVertical className="size-4" aria-hidden />
  </button>;
  return {
    handle, isDragging, onPointerDown,
    row: {
      ref: setNodeRef, style: { transform: CSS.Transform.toString(transform), transition },
      className: cn("model-route-sortable group/sort relative min-w-0", isDragging && "z-10",
        !disabled && (isDragging ? "cursor-grabbing" : "cursor-grab active:cursor-grabbing")),
    },
  };
}
