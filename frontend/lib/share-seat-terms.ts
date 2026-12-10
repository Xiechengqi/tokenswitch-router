/** Seller termination terms for a paid Share seat, as edited in the owner workspace. */
import type { MarketPricingModel, ShareEarlyTermination, ShareMarketSeat, ShareTerminationTerms } from "./types";

/** Highest seller rate the Router accepts, in percent. */
export const MAX_SEAT_TERMINATION_RATE_PERCENT = 50;

export type SeatTerminationDraft = {
  earlyTermination: ShareEarlyTermination;
  /** Percent as typed; empty follows the platform default. */
  terminationRate: string;
};

export function seatTerminationDraft(seat?: Pick<ShareMarketSeat, "terminationTerms">): SeatTerminationDraft {
  const terms = seat?.terminationTerms;
  return {
    earlyTermination: terms?.earlyTermination ?? "allowed",
    terminationRate: terms?.rateSource === "seat" ? String(terms.rateBps / 100) : "",
  };
}

/** Basis points for the typed percent, null for the platform default, or undefined when invalid. */
export function seatTerminationRateBps(value: string): number | null | undefined {
  const text = value.trim();
  if (!text) return null;
  if (!/^\d{1,2}(?:\.\d{1,2})?$/.test(text)) return undefined;
  const bps = Math.round(Number(text) * 100);
  return bps >= 0 && bps <= MAX_SEAT_TERMINATION_RATE_PERCENT * 100 ? bps : undefined;
}

/** A message key with its interpolation params. */
export type SeatTermsMessage = {
  key: "shareRent.terms.trialOnly" | "shareRent.terms.free" | "shareRent.terms.forbidden" | "shareRent.terms.allowed"
    | "shareTermination.legacy" | "shareTermination.quote" | "shareRent.details.trialService" | "marketWallet.serviceBilling"
    | "shareMarket.rentConfirm.serviceMonthly" | "shareMarket.rentConfirm.servicePermanent" | "shareMarket.rentConfirm.serviceFixed";
  params?: Record<string, number>;
};

export type SeatCheckoutTerms = {
  /** The one-line terms under the checkout timeline. */
  summary: SeatTermsMessage & { tone: "calm" | "warn" };
  /** Details panel: how this checkout charges. Null for a free seat. */
  billing: SeatTermsMessage | null;
  /** Details panel: when service starts and ends. A trial-only checkout ends with the trial. */
  service: SeatTermsMessage;
  /**
   * The one early-exit sentence of the paid rental, for the details panel. Null for a free seat.
   * On a trial-only checkout they apply only if the buyer later keeps the seat, so the caller
   * wraps them in `shareRent.details.ifKept`.
   */
  paidTerms: SeatTermsMessage | null;
  /** True when this checkout charges nothing now and the paid terms are conditional. */
  trialOnly: boolean;
};

/**
 * What the buyer agrees to about ending the rental, shared by the checkout summary and its
 * details panel so the two never contradict each other.
 */
export function seatCheckoutTerms({ trialOnly, isFree, policy, pricingModel, serviceDurationDays }: {
  trialOnly: boolean;
  isFree: boolean;
  policy?: ShareTerminationTerms | null;
  pricingModel?: MarketPricingModel;
  serviceDurationDays?: number | null;
}): SeatCheckoutTerms {
  const service: SeatTermsMessage = trialOnly && !isFree ? { key: "shareRent.details.trialService" }
    : pricingModel === "prepaid_calendar_month" ? { key: "shareMarket.rentConfirm.serviceMonthly" }
    : serviceDurationDays == null ? { key: "shareMarket.rentConfirm.servicePermanent" }
    : { key: "shareMarket.rentConfirm.serviceFixed", params: { days: serviceDurationDays } };
  if (isFree) {
    return { summary: { tone: "calm", key: "shareRent.terms.free" }, billing: null, service, paidTerms: null, trialOnly: false };
  }
  const paidSummary: SeatCheckoutTerms["summary"] = !policy ? { tone: "calm", key: "shareTermination.legacy" }
    : policy.earlyTermination === "forbidden" ? { tone: "warn", key: "shareRent.terms.forbidden" }
    : { tone: "calm", key: "shareRent.terms.allowed", params: { rate: policy.rateBps / 100 } };
  const paidTerms: SeatTermsMessage = !policy ? { key: "shareTermination.legacy" }
    : policy.earlyTermination === "forbidden" ? { key: "shareRent.terms.forbidden" }
    : { key: "shareTermination.quote", params: { rate: policy.rateBps / 100 } };
  return trialOnly
    ? { summary: { tone: "calm", key: "shareRent.terms.trialOnly" }, billing: { key: "shareRent.terms.trialOnly" }, service, paidTerms, trialOnly: true }
    : { summary: paidSummary, billing: { key: "marketWallet.serviceBilling" }, service, paidTerms, trialOnly: false };
}
