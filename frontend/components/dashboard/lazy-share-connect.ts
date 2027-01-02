"use client";

import { lazyModule } from "@/components/common/lazy-module";

export const [AppImport] = lazyModule(
  async () => (await import("../market/token/app-import")).AppImport,
  { quiet: true },
);

export const [ShareConnectDialog, preloadShareConnect] = lazyModule(
  async () => (await import("./share-connect-dialog")).ShareConnectDialog,
  { regions: ["clients", "market", "share-market"] },
);

export const [ShareConnectCredentials, preloadCredentials] = lazyModule(
  async () => (await import("./share-connect-dialog")).ShareConnectCredentials,
  { regions: ["clients", "market", "share-market"] },
);

export const [ShareConnectionTests, preloadConnectionTests] = lazyModule(
  async () => (await import("./share-connection-test")).ShareConnectionTests,
  { regions: ["clients", "gateway"] },
);
