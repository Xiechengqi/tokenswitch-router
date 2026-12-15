import type { ShareMarketAppCapability } from "./types";

export type CatalogModel = {
  id: string;
  contextWindow?: number;
  maxOutput?: number;
  reasoning?: string[];
  defaultReasoning?: string;
  inputs?: string[];
  tools?: boolean;
};
export type CatalogGroup = {
  app: string;
  state: "ready" | "pending" | "stale" | "published";
  updatedAt?: number;
  filtered?: string[];
  cache?: { reads: number; hits: number; refreshes: number; errors: number };
  models: CatalogModel[];
};
export type ShareCatalog = {
  shareId: string;
  supported: boolean;
  apps: CatalogGroup[];
};

// A live catalog can narrow a published offer, never expand its permissions.
export function listingCatalog(
  groups: CatalogGroup[],
  capabilities: ShareMarketAppCapability[],
): CatalogGroup[] {
  return capabilities.map((cap) => {
    const live = groups.find((item) => item.app === cap.app);
    const published = cap.models?.length
      ? cap.models
      : cap.upstreamModel
        ? [cap.upstreamModel]
        : [];
    const fallback = !live || live.state === "pending";
    const models = fallback ? published.map((id) => ({ id })) : live.models;
    return {
      app: cap.app,
      updatedAt: live?.updatedAt,
      state: fallback
        ? published.length
          ? "published"
          : "pending"
        : live.state,
      models: models.filter(({ id }) => {
        if (cap.legacyBlockedModels?.includes(id)) return false;
        if (
          cap.modelMode !== "passthrough" &&
          published.length &&
          !published.includes(id)
        )
          return false;
        const filter = cap.requestFilter;
        return (
          !filter ||
          filter.models.includes(id) === (filter.mode === "allowlist")
        );
      }),
    };
  });
}
