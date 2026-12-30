"use client";

// Share and tool checklists use a popover on desktop and a bottom sheet on phones.
import * as React from "react";
import { Button, Drawer, Popover } from "@heroui/react";
import { Plus } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { MAX_MODEL_ROUTE_TARGETS } from "@/lib/model-routing";
import { ModelHubShareOptions } from "./model-hub-share-options";

/** 24rem, as in the panel class below. */
const PANEL_WIDTH = 384;

function useMediaQuery(text: string) {
  const subscribe = React.useCallback((listener: () => void) => {
    const query = window.matchMedia(text);
    query.addEventListener("change", listener);
    return () => query.removeEventListener("change", listener);
  }, [text]);
  return React.useSyncExternalStore(subscribe, () => window.matchMedia(text).matches, () => false);
}

export function ModelHubAddShare({ isDisabled, ...options }: Omit<React.ComponentProps<typeof ModelHubShareOptions>, "t" | "locale"> & { isDisabled?: boolean }) {
  const { t, locale } = useLocaleText();
  return <ModelHubAddMenu label={t("gateway.queue.add")} title={t("gateway.queue.addTitle")} isDisabled={isDisabled} queueCount={options.selected.length}>
    <ModelHubShareOptions {...options} locale={locale} t={t} />
  </ModelHubAddMenu>;
}

export function ModelHubAddMenu({ label, title, isDisabled, queueCount, children }: {
  label: string; title: string; isDisabled?: boolean; queueCount?: number; children: React.ReactNode;
}) {
  const { t } = useLocaleText();
  const phone = useMediaQuery("(max-width: 47.99rem)");
  const wide = useMediaQuery("(min-width: 72rem)") && queueCount != null;
  const [open, setOpen] = React.useState(false);
  const anchor = React.useRef<HTMLSpanElement>(null);
  const [offset, setOffset] = React.useState(8);
  // On wide screens the panel sits at the rule's right side: it covers quota
  // bars there, not the names of the Shares already chosen.
  const show = (next: boolean) => {
    const button = anchor.current?.getBoundingClientRect(), rule = anchor.current?.closest("section")?.getBoundingClientRect();
    if (wide && next && button && rule) setOffset(Math.max(8, rule.right - button.right - PANEL_WIDTH - 14));
    setOpen(next);
  };
  const button = (press?: () => void) => <Button size="sm" variant="outline" isDisabled={isDisabled}
    className="relative h-9 shrink-0 bg-white pointer-coarse:after:absolute pointer-coarse:after:inset-x-0 pointer-coarse:after:-inset-y-1"
    onPress={press} data-model-route-add={queueCount != null || undefined}>
    <Plus className="size-4" aria-hidden />{label}
  </Button>;
  const footer = (
    <div className="flex shrink-0 items-center justify-between gap-3 border-t border-slate-200 py-2 pl-3.5 pr-2">
      <span className="text-xs tabular-nums text-slate-500" role="status">{queueCount == null ? title : t("gateway.queue.selected", { count: queueCount, max: MAX_MODEL_ROUTE_TARGETS })}</span>
      <Button size="sm" variant="outline" className="h-9 pointer-coarse:h-11" onPress={() => setOpen(false)}>{t("gateway.queue.done")}</Button>
    </div>
  );
  if (phone) {
    return <>
      {button(() => setOpen(true))}
      <Drawer.Backdrop isOpen={open} onOpenChange={setOpen}>
        <Drawer.Content placement="bottom">
          <Drawer.Dialog className="flex max-h-[75svh] flex-col bg-card p-0 text-foreground" aria-label={title}>
            {children}
            {footer}
          </Drawer.Dialog>
        </Drawer.Content>
      </Drawer.Backdrop>
    </>;
  }
  return (
    <Popover isOpen={open} onOpenChange={show}>
      <span ref={anchor} className="inline-flex">{button()}</span>
      <Popover.Content placement={wide ? "right bottom" : "bottom start"} offset={wide ? offset : 8} className="light w-[min(24rem,calc(100vw-2rem))] rounded-xl border border-slate-300 bg-white text-slate-900">
        <Popover.Dialog aria-label={title} className="flex max-h-[min(26rem,60svh)] flex-col p-0 outline-none">
          {children}
          {footer}
        </Popover.Dialog>
      </Popover.Content>
    </Popover>
  );
}
