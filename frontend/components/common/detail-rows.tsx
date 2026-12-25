import * as React from "react";
import { ChevronRight, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

/** One bordered list of settings and drill-downs. Disappears when every row is absent. */
export function DetailRows({ children, className }: { children: React.ReactNode; className?: string }) {
  return (
    // Clipping lets a grid shrink this to nothing in a tall dialog, hence the minimum.
    <div className={cn("min-h-max min-w-0 divide-y divide-slate-200 overflow-hidden rounded-xl border border-slate-300 bg-white empty:hidden", className)}>
      {children}
    </div>
  );
}

function RowText({ icon: Icon, title, hint }: { icon: LucideIcon; title: React.ReactNode; hint?: React.ReactNode }) {
  return (
    <>
      <span aria-hidden className="grid size-8 shrink-0 place-items-center rounded-lg bg-slate-100 text-slate-600">
        <Icon className="size-4" />
      </span>
      <span className="grid min-w-0 flex-1 gap-0.5">
        <span className="text-sm font-medium leading-5 text-slate-900">{title}</span>
        {hint ? <span className="min-w-0 break-words text-xs leading-4 text-slate-600">{hint}</span> : null}
      </span>
    </>
  );
}

/** Icon, name, one short line, and the control on the right. */
export function DetailRow({ icon, title, hint, action, children, ...rest }: {
  icon: LucideIcon;
  title: React.ReactNode;
  hint?: React.ReactNode;
  action?: React.ReactNode;
  /** Full-width content under the row, such as an error or a picker. */
  children?: React.ReactNode;
} & Omit<React.HTMLAttributes<HTMLDivElement>, "title">) {
  return (
    <div className="grid min-w-0 gap-3 px-3 py-3" {...rest}>
      <div className="flex min-h-9 min-w-0 items-center gap-3">
        <RowText icon={icon} title={title} hint={hint} />
        {action ? <span className="shrink-0">{action}</span> : null}
      </div>
      {children}
    </div>
  );
}

/** The same row for secondary information that stays closed until asked for. */
export function DetailDisclosure({ icon, title, hint, group, initiallyOpen, onToggle, children }: {
  icon: LucideIcon;
  title: React.ReactNode;
  hint?: React.ReactNode;
  /** Rows with the same group open one at a time. */
  group?: string;
  initiallyOpen?: boolean;
  /** Load the content only once it is asked for. */
  onToggle?: (open: boolean) => void;
  children: React.ReactNode;
}) {
  return (
    <details className="group min-w-0" name={group} open={initiallyOpen} onToggle={onToggle && (event => onToggle(event.currentTarget.open))}>
      <summary className="flex min-h-14 cursor-pointer list-none items-center gap-3 px-3 py-2.5 transition-colors hover:bg-slate-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
        <RowText icon={icon} title={title} hint={hint} />
        <ChevronRight aria-hidden className="size-4 shrink-0 text-slate-400 transition-transform group-open:rotate-90 motion-reduce:transition-none" />
      </summary>
      <div className="min-w-0 px-3 pb-3 pt-1">{children}</div>
    </details>
  );
}
