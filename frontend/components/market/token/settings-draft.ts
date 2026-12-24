// Admission and settings must preview exactly the same draft.
import { api, type Policy, type Price, type Product } from "./common";

export type Decision = {
  shareId: string;
  expectedVersion: number;
  identity: string;
  models: string[];
  explanation: string;
  privateNote: string;
  expiresMs: number;
  manualEvidence: Record<string, string>;
};
export type Suppliers = Record<string, number>;
export type Config = Policy & {
  suppliers: Suppliers;
  products: Product[];
  priceKeys: string[];
  providerTypes: string[];
};
export type Preview = {
  priceStamp?: string;
  removed?: boolean;
  impact?: { added: number; lost?: number; sellers: number; pools: number; beforeReady: number; afterReady: number };
  actualReady?: number;
  model: string;
  supplier: string;
  price: Price | null;
  potential: number;
  outsideSchedule?: number;
  authorized: number;
  ready: number;
};
export type Editable = Pick<Config, "suppliers" | "products"> & { verifications?: Decision[] };
/** Unsaved edits and the revision they started from. */
export type SettingsDraft = Editable & { base: number };
export const previewOf = (config: Config, products: Product[], signal?: AbortSignal, verifications?: Decision[]) =>
  api<{ items: Preview[]; removed?: Preview[] }>(
    "admin/preview",
    "POST",
    {
      enabled: config.enabled,
      verifications,
      suppliers: config.suppliers,
      products,
      rightsConfirmed: false,
      revision: config.revision,
    },
    signal,
  ).then((r) => [...r.items, ...(r.removed ?? [])]);
