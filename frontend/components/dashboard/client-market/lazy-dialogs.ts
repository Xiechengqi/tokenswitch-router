"use client";

import { lazyModule } from "@/components/common/lazy-module";

const regions = ["market", "client-market", "clients"] as const;
export const rentalRegions = [...regions, "account", "share-market", "other"] as const;

export const [ClientAfterTrialDialog, preloadAfterTrial] = lazyModule(
  async () => (await import("./client-after-trial-dialog")).ClientAfterTrialDialog,
  { regions: [...regions, "share-market"] },
);
export const [RentalDetailDrawer, preloadRentalDrawer] = lazyModule(
  async () => (await import("./rental-detail-drawer")).RentalDetailDrawer,
  { regions: rentalRegions },
);
export const [ClientDetailDrawer, preloadClientDetails] = lazyModule(
  async () => (await import("./client-detail-drawer")).ClientDetailDrawer,
  { regions: [...regions, "providers"] },
);
export const [ClientTerminationDialog, preloadTermination] = lazyModule(
  async () => (await import("@/components/market/client-termination-dialog")).ClientTerminationDialog,
  { regions },
);
export const [ClientCheckout, preloadClientCheckout] = lazyModule(
  async () => (await import("./client-checkout")).ClientCheckout,
  { regions: [...regions, "share-market", "settings"] },
);
export const [LazySellerWorkspace, preloadSellerWorkspace] = lazyModule(
  async () => (await import("./seller-workspace")).SellerWorkspace,
  { regions: [...rentalRegions, "metrics"] },
);
