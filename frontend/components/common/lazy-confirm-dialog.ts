"use client";

import { lazyModule } from "./lazy-module";

export const [ConfirmAlertDialog, preloadConfirm] = lazyModule(
  async () => (await import("./confirm-alert-dialog")).ConfirmAlertDialog,
);
