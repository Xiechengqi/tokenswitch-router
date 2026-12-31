"use client";

import * as React from "react";
import { Loader2 } from "lucide-react";
import { useLocaleText } from "@/components/i18n/locale-provider";
import { loadCurrentRegions, type MessageRegion } from "@/lib/i18n";

type Loader<P extends object> = () => Promise<React.ComponentType<P>>;

export function preloadOnIntent(preload?: () => void) {
  return { onPointerEnter: preload, onFocus: preload, onPointerDown: preload };
}

/** Small inline status used only while a user-opened lazy surface arrives. */
function LazyModuleStatus() {
  const { t } = useLocaleText();
  const [visible, setVisible] = React.useState(false);
  React.useEffect(() => {
    const timer = window.setTimeout(() => setVisible(true), 300);
    return () => window.clearTimeout(timer);
  }, []);
  if (!visible) return null;
  return (
    <div role="status" className="fixed bottom-4 right-4 z-[100] flex items-center gap-2 rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm font-medium text-slate-700 shadow-lg">
      <Loader2 className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
      {t("common.loading")}
    </div>
  );
}

type LazyOptions = {
  /** A page can keep its skeleton in place until the module is ready. */
  fallback?: React.ReactNode;
  /** Nobody asked for this surface (the bell, a reminder): show no status. */
  quiet?: boolean;
  /** Text the surface needs beyond its page's own, fetched along with it. */
  regions?: readonly MessageRegion[];
};

/**
 * Code-splits one exported component and keeps the split out of the first
 * bundle. A chunk the network dropped is fetched again by `chunk-recovery`, so
 * the import below just takes longer. `preload` is safe for hover or idle.
 */
export function lazyModule<P extends object>(loader: Loader<P>, { fallback, quiet = false, regions = [] }: LazyOptions = {}) {
  let component: React.ComponentType<P> | null = null;
  let pending: Promise<void> | null = null;
  const listeners = new Set<() => void>();
  const subscribe = (listener: () => void) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const load = () => {
    pending ??= Promise.all([loader(), loadCurrentRegions(regions)]).then(([loaded]) => {
      component = loaded;
      listeners.forEach((listener) => listener());
    }).catch((error) => {
      pending = null;
      console.error(error);
    });
  };
  function LazyModule(props: P) {
    const Loaded = React.useSyncExternalStore(subscribe, () => component, () => null);
    React.useEffect(load, []);
    if (Loaded) return <Loaded {...props} />;
    return quiet ? null : fallback ?? <LazyModuleStatus />;
  }
  return [LazyModule, load] as const;
}
