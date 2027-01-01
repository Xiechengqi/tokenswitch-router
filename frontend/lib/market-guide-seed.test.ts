import assert from "node:assert/strict";
import test from "node:test";
import { seededMarketGuide } from "./market-guide-seed";

const loading = { settled: false };
const seed = {
  token: { open: true, models: 1, lowestPpm: 750000 },
  share: { open: true, offers: 2, from30: 3100 },
  client: { available: 1, fromCents: 0, approval: true },
  families: [{ key: "openai", tokenPpm: 900000, share: { 30: 3100 } }],
};

test("missing and malformed home guides leave the request alone", () => {
  for (const value of [
    undefined, null, "{}", [], {}, { families: [] }, { ...seed, families: [null] },
    { ...seed, token: { ...seed.token, models: "1" } },
    { ...seed, share: { ...seed.share, from30: 0.5 } },
    { ...seed, client: { ...seed.client, approval: "true" } },
  ]) assert.equal(seededMarketGuide(loading, value, 10), loading);
});

test("a public guide covers the first minute even if one market is unavailable", () => {
  const partial = { ...seed, share: null, families: [] };
  assert.deepEqual(seededMarketGuide(loading, partial, 0), { data: partial, settled: false });
  assert.equal(seededMarketGuide(loading, seed, 59_999).data, seed);
  assert.equal(seededMarketGuide(loading, seed, 60_000), loading);
  assert.equal(seededMarketGuide(loading, seed, 90_000), loading);
});

test("live data wins and a failed first request keeps the unexpired seed", () => {
  const live = { settled: true, data: { token: null, share: null, client: null, families: [] } };
  assert.equal(seededMarketGuide(live, seed, 100), live);
  const failed = { settled: true, failed: true };
  assert.deepEqual(seededMarketGuide(failed, seed, 100), { ...failed, data: seed });
  assert.equal(seededMarketGuide(failed, seed, 60_001), failed);
});
