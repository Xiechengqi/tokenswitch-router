"use client";

import { Drawer } from "@heroui/react";
import { ClientOnlineHeatmap } from "./client-online-heatmap";
import { ShareModelHealthHeatmap } from "./share-model-health-heatmap";
import { ShareEditStatusBanner } from "./share-edit/share-edit-section";
import {
  ClientLinkedSharesPanel, ClientProvidersPanel, DrawerSection, ShareEmailUsagePanel,
  ShareModelHealthChecks, ShareProviderRequestsPanel, ShareProvidersPanel,
} from "./drawer-panels";

// One loading boundary for the whole drawer, even when it contains several panels.
const panels = {
  Drawer, DrawerSection, ClientLinkedSharesPanel, ClientProvidersPanel, ClientOnlineHeatmap,
  ShareProvidersPanel, ShareModelHealthHeatmap, ShareEditStatusBanner, ShareEmailUsagePanel,
  ShareProviderRequestsPanel, ShareModelHealthChecks,
};

export function BoardDrawers({ children }: { children: (components: typeof panels) => React.ReactNode }) {
  return children(panels);
}
