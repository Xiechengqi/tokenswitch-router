import assert from "node:assert/strict";
import test from "node:test";
import { CUSTOM, DAY, sameOffer, sourceRows, verificationDraft, withApis, withOffer, withoutOffer, withVerified, type Reviewed } from "./settings-edit";
import type { Decision, Editable } from "./settings-draft";

const config: Editable = {
  suppliers: { codex_oauth: 100000, openrouter: 200000 },
  apiRules: { codex_oauth: ["responses", "chat"], openrouter: ["chat"] },
  products: [
    { model: "m", priceKey: "m", enabled: true, sources: { codex_oauth: 50000 }, apiRules: { codex_oauth: ["chat"] } },
  ],
};
const decision = { shareId: "s", apis: ["messages"], models: ["m", "new"] } as unknown as Decision;

test("adding a model that another supplier sells joins it", () => {
  const next = withOffer(config.products, config.products[0], "openrouter", null);
  assert.equal(next.length, 1);
  assert.deepEqual(next[0].sources, { codex_oauth: 50000, openrouter: null });
  assert.deepEqual(next[0].apiRules, { codex_oauth: ["chat"] });
  assert.equal(sameOffer(config.products[0], next[0], "codex_oauth"), true);
  assert.equal(sameOffer(config.products[0], next[0], "openrouter"), false);
  // Going back to the supplier's APIs drops only this supplier's own list.
  const back = withOffer(next, next[0], "codex_oauth", null);
  assert.deepEqual(back[0], { ...next[0], sources: { codex_oauth: null, openrouter: null }, apiRules: {} });
});

test("removing a model from a supplier leaves the others alone", () => {
  const both = withOffer(config.products, config.products[0], "openrouter", null);
  assert.deepEqual(withoutOffer(both, "m", "codex_oauth")[0].sources, { openrouter: null });
  assert.deepEqual(withoutOffer(both, "m", "codex_oauth")[0].apiRules, {});
  assert.deepEqual(withoutOffer(config.products, "m", "codex_oauth"), []);
});

test("a model never keeps an API its supplier stopped accepting", () => {
  assert.deepEqual(withApis(config.products, "codex_oauth", ["responses"])[0].apiRules, { codex_oauth: [] });
  assert.equal(withApis(config.products, "openrouter", [])[0], config.products[0]);
});

test("verifying a source prices its models and opens its APIs in one draft", () => {
  const offers = [
    { model: "m", priceKey: "ignored", ppm: null },
    { model: "new", priceKey: "list", ppm: 30000 },
  ];
  const next = withVerified(config, decision, offers);
  assert.equal(next.suppliers[CUSTOM], 100000);
  assert.deepEqual(next.apiRules[CUSTOM], ["messages"]);
  assert.deepEqual(next.products[0], { ...config.products[0], sources: { codex_oauth: 50000, [CUSTOM]: null } });
  assert.deepEqual(next.products[1], {
    model: "new",
    priceKey: "list",
    enabled: true,
    sources: { [CUSTOM]: 30000 },
    apiRules: {},
  });
  // Reviewing it again replaces the decision and widens a model's own list.
  next.products[1].apiRules = { [CUSTOM]: ["chat"] };
  const again = withVerified(next, { ...decision, models: ["new"] }, []);
  assert.equal(again.verifications?.length, 1);
  assert.deepEqual(again.products[1].apiRules, { [CUSTOM]: ["chat", "messages"] });
});

test("a renewal occupies one row and uses the latest scope and a fresh term", () => {
  const now = Date.UTC(2026, 11, 29);
  const v: Reviewed = {
    shareId: "s", subdomain: "studio-pro", status: "verified", expiring: true, listed: true,
    apis: ["responses"], models: ["astra"], explanation: "Reviewed", expiresMs: now + 2 * DAY,
  };
  const r = { ...v, id: "request", seller: "seller", models: ["new"], note: "", createdMs: now };
  const { saved, requested } = sourceRows([v], [r], []);
  assert.equal(saved.length, 0);
  assert.equal(requested.length, 1);
  assert.equal(requested[0].renewal?.expiresMs, v.expiresMs);
  assert.deepEqual(sourceRows([v], [r], [decision]), { saved: [], requested: [] });
  assert.deepEqual(verificationDraft(v, r, now), { scope: v, explanation: "Reviewed", expiresMs: now + 30 * DAY });
  assert.equal(verificationDraft({ ...v, expiring: false }, r, now).expiresMs, v.expiresMs);
  assert.equal(verificationDraft(null, undefined, now).expiresMs, now + 30 * DAY);
  const expired = { ...v, status: "expired", expiring: false };
  assert.equal(sourceRows([expired], [r], []).requested[0].renewal, expired);
  assert.equal(sourceRows([expired], [{ ...r, createdMs: expired.expiresMs }], []).requested[0].renewal, undefined);
});
