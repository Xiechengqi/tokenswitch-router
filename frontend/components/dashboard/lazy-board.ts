"use client";

import { lazyModule } from "@/components/common/lazy-module";

const clients = ["clients"] as const;
const share = ["clients", "market", "share-market", "gateway", "other"] as const;

export const [HomeMine] = lazyModule(
  async () => (await import("./home-mine")).HomeMine, { quiet: true, regions: share },
);
export const [BoardDrawers, preloadDrawers] = lazyModule(
  async () => (await import("./board-drawers")).BoardDrawers, { regions: [...share, "client-market"] },
);
export const [ShareEditDialog, preloadShareEdit] = lazyModule(
  async () => (await import("./share-edit-dialog")).ShareEditDialog, { regions: [...share, "operations"] },
);
export const [ClientLogsDialog, preloadLogs] = lazyModule(
  async () => (await import("./client-logs-dialog")).ClientLogsDialog, { regions: clients },
);
export const [ClientSubdomainChangeDialog, preloadSubdomain] = lazyModule(
  async () => (await import("./client-subdomain-change-dialog")).ClientSubdomainChangeDialog, { regions: clients },
);
export const [InstallGuideDialog, preloadInstall] = lazyModule(
  async () => (await import("./install-guide-dialog")).InstallGuideDialog, { regions: clients },
);
export const [ClientLifecycleDialog, preloadLifecycle] = lazyModule(
  async () => (await import("./client-lifecycle")).ClientLifecycleDialog, { regions: clients },
);
export const [ReservedAddressesDialog, preloadReserved] = lazyModule(
  async () => (await import("./client-lifecycle")).ReservedAddressesDialog, { regions: clients },
);
