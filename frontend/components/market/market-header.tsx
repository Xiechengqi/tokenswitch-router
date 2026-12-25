"use client";

import * as React from "react";
import { Button } from "@heroui/react";
import { SegmentedControl, type SegmentedControlItem } from "@/components/common/segmented-control";

/** The gutter the top bar and the footer use. Everything on a page lines up with the logo. */
export const marketPage = "mx-auto grid w-[calc(100%-2rem)] min-w-0 max-w-7xl gap-5 pb-12";

/** The top of a market: what it is, what the open view is for, and the other views. */
export function MarketHeader<T extends string>({
  title,
  intro,
  view,
  items,
  show,
  signIn,
}: {
  title: string;
  intro: string;
  view: T;
  /** A single view needs no switch, so none is shown. */
  items: SegmentedControlItem<T>[];
  show: (view: T) => void;
  /** What a visitor gets by signing in. Absent once signed in. */
  signIn?: string;
}) {
  return (
    <header className="flex min-w-0 flex-wrap items-end justify-between gap-3 border-b border-slate-200 pb-3">
      <div className="min-w-0">
        <h1 className="text-lg font-semibold text-slate-900">{title}</h1>
        <p className="text-sm leading-5 text-slate-600">{intro}</p>
      </div>
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {items.length > 1 ? (
          <SegmentedControl<T> value={view} size="md" ariaLabel={title} items={items} onChange={show} />
        ) : null}
        {signIn ? (
          <Button
            size="sm"
            variant="outline"
            className="h-9"
            onPress={() => window.dispatchEvent(new CustomEvent("router-open-login"))}
          >
            {signIn}
          </Button>
        ) : null}
      </div>
    </header>
  );
}
