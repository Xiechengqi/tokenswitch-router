import assert from "node:assert/strict";
import test from "node:test";
import { listingCatalog, type CatalogGroup } from "./share-catalog";
import type { ShareMarketAppCapability } from "./types";

const live: CatalogGroup = {
  app: "codex",
  state: "ready",
  models: [{ id: "one" }, { id: "two" }],
};
const cap: ShareMarketAppCapability = {
  app: "codex",
  modelMode: "passthrough",
  providerFamily: "other",
  healthState: "unknown",
};
test("catalog respects published market filters, including exclusions", () => {
  assert.deepEqual(
    listingCatalog(
      [live],
      [{ ...cap, requestFilter: { mode: "allowlist", models: ["one"] } }],
    )[0].models,
    [{ id: "one" }],
  );
  assert.deepEqual(
    listingCatalog([live], [{ ...cap, legacyBlockedModels: ["one"] }])[0]
      .models,
    [{ id: "two" }],
  );
  assert.deepEqual(
    listingCatalog(
      [live],
      [{ ...cap, modelMode: "fixed", upstreamModel: "two" }],
    )[0].models,
    [{ id: "two" }],
  );
});
test("only missing live data falls back to the listing", () => {
  const contract = { ...cap, models: ["one"] };
  assert.equal(listingCatalog([], [contract])[0].state, "published");
  assert.deepEqual(
    listingCatalog([{ ...live, models: [] }], [contract])[0].models,
    [],
  );
});
