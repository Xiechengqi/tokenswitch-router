"use client";

import { lazyModule } from "@/components/common/lazy-module";

export const [InPlaceTopup, preloadTopup] = lazyModule(
  async () => (await import("./in-place-topup")).InPlaceTopup,
  { regions: ["market", "share-market", "settings", "vouchers", "other"] },
);
