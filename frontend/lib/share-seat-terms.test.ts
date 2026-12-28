import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "./i18n-all";
import { seatCheckoutTerms, seatTerminationDraft, seatTerminationRateBps } from "./share-seat-terms";

test("an empty rate follows the platform and a typed rate is capped at 50%", () => {
  assert.equal(seatTerminationRateBps(""), null);
  assert.equal(seatTerminationRateBps("  "), null);
  assert.equal(seatTerminationRateBps("0"), 0);
  assert.equal(seatTerminationRateBps("12.5"), 1250);
  assert.equal(seatTerminationRateBps("50"), 5000);
  for (const invalid of ["50.01", "51", "-1", "1e1", "abc", "10.123", "100"]) {
    assert.equal(seatTerminationRateBps(invalid), undefined, invalid);
  }
});

test("a seat's draft shows only a seller-set rate; platform rates stay a placeholder", () => {
  assert.deepEqual(seatTerminationDraft(), { earlyTermination: "allowed", terminationRate: "" });
  assert.deepEqual(
    seatTerminationDraft({ terminationTerms: { version: 1, rateBps: 1000, earlyTermination: "allowed", rateSource: "router" } }),
    { earlyTermination: "allowed", terminationRate: "" },
  );
  assert.deepEqual(
    seatTerminationDraft({ terminationTerms: { version: 1, rateBps: 2550, earlyTermination: "forbidden", rateSource: "seat" } }),
    { earlyTermination: "forbidden", terminationRate: "25.5" },
  );
});

const forbidden = { version: 1, rateBps: 1000, earlyTermination: "forbidden" as const };
const allowed = { version: 1, rateBps: 1250, earlyTermination: "allowed" as const };

test("a trial-only checkout summarises the trial and keeps a forbidden rule for the kept seat only", () => {
  assert.deepEqual(seatCheckoutTerms({ trialOnly: true, isFree: false, policy: forbidden, pricingModel: "prepaid_calendar_month" }), {
    summary: { tone: "calm", key: "shareRent.terms.trialOnly" },
    billing: { key: "shareRent.terms.trialOnly" },
    service: { key: "shareRent.details.trialService" },
    paidTerms: { key: "shareRent.terms.forbidden" },
    trialOnly: true,
  });
});

test("trial-only details say access ends with the trial and never start a paid month", () => {
  const terms = seatCheckoutTerms({ trialOnly: true, isFree: false, policy: allowed, pricingModel: "prepaid_calendar_month" });
  for (const locale of ["en", "zh-CN"] as const) {
    const lines = [terms.billing, terms.service].map(line => messages[locale][line!.key]);
    assert.ok(lines.every(line => !/paid calendar month|付费日历月/.test(line)), locale);
  }
});

test("a monthly seat that allows early ending states one early-exit rule, never a no-refund clause", () => {
  const terms = seatCheckoutTerms({ trialOnly: false, isFree: false, policy: allowed, pricingModel: "prepaid_calendar_month" });
  assert.deepEqual(terms.billing, { key: "marketWallet.serviceBilling" });
  assert.deepEqual(terms.service, { key: "shareMarket.rentConfirm.serviceMonthly" });
  assert.deepEqual(terms.paidTerms, { key: "shareTermination.quote", params: { rate: 12.5 } });
  assert.doesNotMatch(messages.en[terms.service.key], /refund/i);
  assert.doesNotMatch(messages["zh-CN"][terms.service.key], /不退/);
  assert.deepEqual(seatCheckoutTerms({ trialOnly: false, isFree: false, policy: allowed, serviceDurationDays: 30 }).service,
    { key: "shareMarket.rentConfirm.serviceFixed", params: { days: 30 } });
});

test("a paid checkout shows the forbidden rule in both the summary and the details", () => {
  const terms = seatCheckoutTerms({ trialOnly: false, isFree: false, policy: forbidden });
  assert.deepEqual(terms.summary, { tone: "warn", key: "shareRent.terms.forbidden" });
  assert.deepEqual(terms.paidTerms, { key: "shareRent.terms.forbidden" });
  assert.equal(terms.trialOnly, false);
});

test("a paid checkout with early ending allowed quotes the rate; legacy quotes keep their terms", () => {
  const terms = seatCheckoutTerms({ trialOnly: false, isFree: false, policy: allowed });
  assert.deepEqual(terms.summary, { tone: "calm", key: "shareRent.terms.allowed", params: { rate: 12.5 } });
  assert.deepEqual(terms.paidTerms, { key: "shareTermination.quote", params: { rate: 12.5 } });
  const legacy = seatCheckoutTerms({ trialOnly: false, isFree: false, policy: null });
  assert.deepEqual(legacy.summary, { tone: "calm", key: "shareTermination.legacy" });
  assert.deepEqual(legacy.paidTerms, { key: "shareTermination.legacy" });
});

test("a free seat has no paid terms", () => {
  for (const policy of [forbidden, allowed, null]) {
    assert.deepEqual(seatCheckoutTerms({ trialOnly: false, isFree: true, policy }), {
      summary: { tone: "calm", key: "shareRent.terms.free" },
      billing: null,
      service: { key: "shareMarket.rentConfirm.servicePermanent" },
      paidTerms: null,
      trialOnly: false,
    });
  }
});
