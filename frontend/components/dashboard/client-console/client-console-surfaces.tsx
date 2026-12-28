"use client";

import * as React from "react";
import { lazyModule } from "@/components/common/lazy-module";
import type { ClientConsoleDock as ClientConsoleDockComponent } from "./client-console-dock";
import type { ClientConsoleWindowLayer as ClientConsoleWindowLayerComponent } from "./client-console-window";
import { useClientConsole } from "./client-console-manager";

type DockProps = Record<string, never>;
type LayerProps = Record<string, never>;

const [LazyWindowLayer] = lazyModule<LayerProps>(async () =>
  (await import("./client-console-window")).ClientConsoleWindowLayer, { regions: ["clients"] });
const [LazyDock] = lazyModule<DockProps>(async () =>
  (await import("./client-console-dock")).ClientConsoleDock, { quiet: true, regions: ["clients"] });

/** Window management stays synchronous in the provider; only the iframe UI is split. */
export function ClientConsoleSurfaces() {
  const { windows } = useClientConsole();
  if (!windows.length) return null;
  return (
    <>
      <LazyWindowLayer />
      <LazyDock />
    </>
  );
}
