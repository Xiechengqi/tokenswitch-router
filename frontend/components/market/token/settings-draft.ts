// Preview and publication use the same API scopes and verification decisions.
import { api, type Api, type ApiRulesMap, type Policy, type Price, type Product } from "./common";

export type Decision = {
  apis: Api[];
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
type Affected = { sellers: number; shares: number };
export type SellerImpact = {
  lower: Affected & { fromPpm?: number; toPpm?: number; feeBps?: number };
  stopped: Affected;
};
export type Config = Policy & {
  trialsEnabled?: boolean;
  trialStats?: { buyers: number; orders: number; converted: number };
  suppliers: Suppliers;
  apiCapabilities: ApiRulesMap;
  apiRules: ApiRulesMap;
  products: Product[];
  priceKeys: string[];
  providerTypes: string[];
  apiBlocks?: Record<string, string>;
};
export type Preview = {
  officialChange?: import("./pricing").OfficialChange | null;
  api: Api;
  priceStamp?: string;
  removed?: boolean;
  blocked?: Record<string, number>;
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
export type Editable = Pick<Config, "suppliers" | "products" | "apiRules"> & { verifications?: Decision[] };
/** Unsaved edits and the revision they started from. */
export type SettingsDraft = Editable & { base: number };
export const previewOf = (config: Config, products: Product[], signal?: AbortSignal, verifications?: Decision[]) =>
  api<{ items: Preview[]; removed?: Preview[]; priceStamp: string; affectedKeys: number; sellerImpact?: SellerImpact; readyPools: number }>(
    "admin/preview",
    "POST",
    {
      enabled: config.enabled,
      verifications,
      suppliers: config.suppliers,
      apiRules: config.apiRules,
      products,
      rightsConfirmed: false,
      revision: config.revision,
    },
    signal,
  ).then((r) => ({
    items: [...r.items, ...(r.removed ?? [])],
    priceStamp: r.priceStamp,
    affectedKeys: r.affectedKeys,
    sellerImpact: r.sellerImpact,
    readyPools: r.readyPools,
  }));
