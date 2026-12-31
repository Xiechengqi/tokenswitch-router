/*
 * Pure rental-term draft logic shared by the listing dialogs and node tests.
 * Keep this file free of React/HeroUI imports so it can load in node:test.
 */
import { parseNonNegativeUsdMinor } from "@/lib/market-wallet-money";
import {
  validListingTitle,
  type ListingTermsPayload,
  type OnlineListing,
} from "@/lib/online-client-market";

/** An empty `freeDays` means no limit; an empty `trialHours` means no trial. */
export type ListingTermsDraft = {
  mode: "free" | "monthly";
  idleRelease: boolean;
  price: string;
  freeDays: string;
  trialHours: string;
  title: string;
  accessPolicy: "open" | "approval";
};

export const EMPTY_LISTING_TERMS: ListingTermsDraft = { mode: "free", idleRelease: true, price: "", freeDays: "", trialHours: "", title: "", accessPolicy: "open" };
const MAX_FREE_DAYS = 365;
const MAX_TRIAL_HOURS = 720;

/** A fresh add-listing draft starts from the seller's loaded policy, not from an unrelated default. */
export function freshListingTermsDraft(accessPolicy?: "open" | "approval"): ListingTermsDraft {
  return { ...EMPTY_LISTING_TERMS, accessPolicy: accessPolicy ?? EMPTY_LISTING_TERMS.accessPolicy };
}

/** Merge a late policy answer into the draft without touching any manual field the seller typed. */
export function mergeLoadedAccessPolicy(
  draft: ListingTermsDraft,
  accessPolicy: "open" | "approval",
  preserveManualChoice: boolean,
): ListingTermsDraft {
  return preserveManualChoice ? draft : { ...draft, accessPolicy };
}

export function draftFromListing(
  listing: Pick<OnlineListing, "cyclePriceMinor" | "idleRelease" | "freeDays" | "trialHours" | "title" | "accessPolicy">,
): ListingTermsDraft {
  const paid = listing.cyclePriceMinor > 0;
  return {
    idleRelease: listing.idleRelease ?? true,
    mode: paid ? "monthly" : "free",
    price: paid ? (listing.cyclePriceMinor / 100).toFixed(2) : "",
    freeDays: !paid && listing.freeDays ? String(listing.freeDays) : "",
    trialHours: paid && listing.trialHours > 0 ? String(listing.trialHours) : "",
    title: listing.title ?? "",
    accessPolicy: listing.accessPolicy ?? "open",
  };
}

/** Validate the draft. `payload` is present only when every field is valid. */
export function listingTermsFrom(draft: ListingTermsDraft) {
  const paid = draft.mode === "monthly";
  // Free listings limit days per renter; monthly listings offer a trial in hours.
  const term = (paid ? draft.trialHours : draft.freeDays).trim();
  const maxTerm = paid ? MAX_TRIAL_HOURS : MAX_FREE_DAYS;
  const validTerm = !term || (/^\d+$/.test(term) && Number(term) >= 1 && Number(term) <= maxTerm);
  const minor = paid ? parseNonNegativeUsdMinor(draft.price.trim().replace(/^0+(?=\d)/, "")) : 0;
  const validPrice = !paid || (minor !== null && minor > 0 && minor <= 100_000_000);
  const validTitle = validListingTitle(draft.title);
  const payload: ListingTermsPayload | null =
    validTerm && validPrice && validTitle && minor !== null
      ? {
          cyclePriceMinor: minor,
          ...(!paid && { idleRelease: draft.idleRelease }),
          freeDays: !paid && term ? Number(term) : null,
          trialHours: paid && term ? Number(term) : 0,
          title: draft.title.trim() || null,
        }
      : null;
  return { paid, term, maxTerm, validTerm, validPrice, validTitle, payload };
}
