import { Circle, CircleCheck } from "lucide-react";
import { muted, tab } from "./common";

export function SearchToggle({ label, hint, on, disabled, change }: {
  label: string;
  hint: string;
  on: boolean;
  disabled?: boolean;
  change: (on: boolean) => void;
}) {
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
      <button
        type="button"
        aria-pressed={on}
        disabled={disabled}
        className={tab(on) + " disabled:cursor-not-allowed"}
        onClick={() => change(!on)}
      >
        {on ? <CircleCheck aria-hidden className="size-4" /> : <Circle aria-hidden className="size-4" />}
        {label}
      </button>
      <span className={muted}>{hint}</span>
    </div>
  );
}
