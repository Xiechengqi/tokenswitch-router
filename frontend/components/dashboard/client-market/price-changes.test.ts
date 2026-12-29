import assert from "node:assert/strict";
import test from "node:test";
import type { MessageKey, MessageValues } from "@/lib/i18n";
import { interpolate, messages } from "@/lib/i18n-all";
import { clientLeaseActions } from "@/lib/user-notifications";
import { editPrice, priceLine, reclaimChoices, walletGap } from "./price-changes";

const end = Date.UTC(2027, 1, 28) / 1000;
const followingMonthAt = Date.UTC(2027, 2, 31) / 1000;
const item = { id: "r", cyclePriceMinor: 900, paidThrough: end, followingMonthAt };
const increase = { version: "v", priceMinor: 1200, effectiveAt: end, agreedAt: null };
const now = end - 7 * 86400;

for (const locale of ["zh-CN", "en"] as const) {
  const t = (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
  const zh = locale === "zh-CN";
  test(`listing-only default, both dates and month-end reclaim in ${locale}`, () => {
    const keep = editPrice(item, 1200, false, now, locale, t);
    assert.equal(keep?.proposal, undefined);
    assert.match(keep!.keep, /9\.00/);
    const raise = editPrice(item, 1200, true, now, locale, t)!;
    assert.equal(raise.proposal?.effectiveAt, end);
    assert.match(raise.hint, zh ? /租户要先同意/ : /agree/);
    assert.match(raise.hint, /12\.00/);
    assert.equal(editPrice(item, 1200, true, now + 1, locale, t)?.proposal?.effectiveAt, followingMonthAt);
    const lower = editPrice(item, 600, true, end - 1, locale, t)!;
    assert.match(lower.hint, zh ? /自动生效/ : /automatically/);
    assert.equal(lower.proposal?.effectiveAt, end);
    assert.equal(editPrice({ ...item, priceChange: { ...increase, agreedAt: now } }, 1500, true, now, locale, t)?.proposal, undefined);
    assert.deepEqual(reclaimChoices(end, end - 72 * 3600 - 1), ["period_end", "notice", "immediate"]);
    assert.deepEqual(reclaimChoices(end, end - 72 * 3600), ["notice", "immediate"]);
    assert.equal(t("clientMarket.reclaim.periodEnd"), zh ? "本期结束时" : "End when this month ends");
  });

  test(`both parties see the same suspension deadline in ${locale}`, () => {
    const date = "2027-02-28 18:00";
    const buyer = t("clientMarket.price.paused", { date });
    const seller = t("clientMarket.seller.renewalPaused", { date });
    assert.ok(buyer.includes(date) && seller.includes(date));
    assert.match(buyer, zh ? /账号、Share 和 Key/ : /accounts, Shares and API keys/);
    assert.doesNotMatch(seller, /余额|还差|balance|shortfall|\$/i);
  });

  test(`seller and tenant price lines distinguish all four states in ${locale}`, () => {
    for (const role of ["seller", "buyer"] as const) {
      const line = (priceMinor: number, agreedAt: number | null) =>
        priceLine(role, 900, { ...increase, priceMinor, agreedAt }, locale, t);
      assert.equal(priceLine(role, 900, null, locale, t), "");
      assert.match(line(1200, null), /12\.00/);
      assert.match(line(1200, null), role === "seller" ? (zh ? /等租户同意/ : /Waiting/) : /9\.00/);
      assert.match(line(1200, now), zh ? /已同意/ : /Agreed/);
      assert.match(line(600, null), zh ? /自动生效/ : /automatically/);
    }
    assert.equal(t("clientMarket.price.agree"), zh ? "同意新价格" : "Agree to new price");
    assert.match(t("clientMarket.price.warning"), zh ? /数据会删除/ : /deleted/);
  });
}

test("consent compares spendable funds and price reminders open review before backup", () => {
  assert.equal(walletGap("103680000", "0", 1200), 0n);
  assert.equal(walletGap("103680000", "86400", 1200), 86400n);
  const actions = clientLeaseActions({
    id: "notice", category: "client", objectKind: "client_lease", objectId: "r", createdAt: "2027-02-25T00:00:00Z",
    readAt: null, eventKind: "client_lease_expiring", payload: { leaseId: "r", term: "price" },
  });
  assert.deepEqual(actions?.slice(0, 2).map(a => a.label), ["clientMarket.price.review", "clientMarket.expiry.backup"]);
});
