import assert from "node:assert/strict";
import test from "node:test";
import { draftFromListing, EMPTY_LISTING_TERMS, freshListingTermsDraft, listingTermsFrom, mergeLoadedAccessPolicy } from "./client-listing-terms-draft";

test("paid listing terms default to open access but do not submit policy with the listing", () => {
  const draft = {
    ...EMPTY_LISTING_TERMS,
    mode: "monthly" as const,
    price: "9.00",
    accessPolicy: "approval" as const,
  };
  const result = listingTermsFrom(draft);
  assert.equal(result.paid, true);
  assert.deepEqual(result.payload, {
    cyclePriceMinor: 900,
    freeDays: null,
    trialHours: 0,
    title: null,
  });
  assert.equal(draft.accessPolicy, "approval");
  assert.equal(EMPTY_LISTING_TERMS.accessPolicy, "open");
});

test("editing a listing keeps its approval policy as the initial choice", () => {
  const draft = draftFromListing({
    cyclePriceMinor: 1200,
    freeDays: null,
    trialHours: 4,
    title: "Tokyo line",
    accessPolicy: "approval",
  });
  assert.equal(draft.mode, "monthly");
  assert.equal(draft.price, "12.00");
  assert.equal(draft.trialHours, "4");
  assert.equal(draft.accessPolicy, "approval");
  assert.equal(listingTermsFrom(draft).payload?.title, "Tokyo line");
});

test("a late policy answer fills the choice without wiping typed terms or a manual choice", () => {
  const typed = {
    ...freshListingTermsDraft(),
    mode: "monthly" as const,
    price: "8.50",
    title: "Typed title",
  };
  assert.deepEqual(mergeLoadedAccessPolicy(typed, "approval", false), {
    ...typed,
    accessPolicy: "approval",
  });
  assert.equal(mergeLoadedAccessPolicy(typed, "approval", true), typed);
  assert.equal(freshListingTermsDraft("approval").accessPolicy, "approval");
  assert.equal(freshListingTermsDraft().accessPolicy, EMPTY_LISTING_TERMS.accessPolicy);
});

test("policy save failures use localized market copy and a policy-specific conflict", async () => {
  const { readFile } = await import("node:fs/promises");
  for (const file of [
    new URL("./client-listing-terms.tsx", import.meta.url),
    new URL("./client-listing-add-dialog.tsx", import.meta.url),
  ]) {
    const source = await readFile(file, "utf8");
    assert.match(source, /onlineMarketError\(cause, t\)/, file.href);
    assert.match(source, /clientMarket\.listing\.accessConflict/, file.href);
  }
});

test("only free offers submit the idle release choice, defaulting on", () => {
  assert.equal(listingTermsFrom(EMPTY_LISTING_TERMS).payload?.idleRelease, true);
  const off = draftFromListing({ cyclePriceMinor: 0, freeDays: null, trialHours: 0, idleRelease: false });
  assert.equal(listingTermsFrom(off).payload?.idleRelease, false);
  assert.equal(listingTermsFrom({ ...off, mode: "monthly", price: "1" }).payload?.idleRelease, undefined);
});
