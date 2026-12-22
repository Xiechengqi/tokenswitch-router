import assert from "node:assert/strict";
import test from "node:test";
import { parseGrantCapabilityPreview } from "./share-grant-capabilities";

test("image coverage accepts independent route results, rejects forged variants and preserves old previews", () => {
  const check = (imagePrices?: unknown, extra = {}) => parseGrantCapabilityPreview({
    displayVersion: 3, shareId: "s", configRevision: 5, ready: true, unavailable: false,
    rows: [{
      operation: "image.generate", selected: false, available: true, needsReconfirm: false, usdAvailable: true,
      codexBilling: [{ app: "codex", binding: "a".repeat(64), status: "ready", routes: ["gpt-image-2 · images"], imagePrices, ...extra }],
    }],
  }, "s", { expectedConfigRevision: 5, grantCapabilityEdits: {} });
  const api = { model: "gpt-image-2", surface: "images", status: "ready", variant: "1024x1024/medium" };
  const chat = { ...api, model: "gpt-6.2-sol", surface: "http", status: "price" };
  assert.equal(check().rows.length, 1);
  assert.equal(check([api], { boundedDefaults: true }).rows[0].codexBilling?.[0].boundedDefaults, true);
  assert.throws(() => check([api], { boundedDefaults: "yes" }), /CAPABILITY_STATE_CHANGED/);
  assert.throws(() => check([api], { storeScope: "x" }), /CAPABILITY_STATE_CHANGED/);
  assert.equal(check([api,chat]).rows[0].codexBilling?.[0].imagePrices?.[1].status, "price");
  assert.throws(() => check([{ ...api, surface: "unknown" }]), /CAPABILITY_STATE_CHANGED/);
  assert.throws(() => check([{ ...chat, variant: "custom" }]), /CAPABILITY_STATE_CHANGED/);
  assert.throws(() => check(Array(17).fill(api)), /CAPABILITY_STATE_CHANGED/);
});
