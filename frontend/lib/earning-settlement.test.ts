import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync, existsSync } from "node:fs";
import { interpolate, messages, type AppLocale } from "./i18n-all";
import { incomeText, mergeIncomeDays } from "./earning-settlement";
import type { MarketProviderIncomeDay } from "./market-wallet-api";
import { roundWalletUnits } from "./market-wallet-money";

const text = (locale: AppLocale) => incomeText(locale, (key, values) => interpolate(messages[locale][key], values));
const en = text("en");
const zh = text("zh-CN");
const day: MarketProviderIncomeDay = {
  day: "2026-12-25", netUnits: "156297600", shareUnits: "109728000", clientUnits: "0", tokenUnits: "46569600",
  creditedUnits: "0", pendingUnits: "156297600", restrictedUnits: "0", unlockAt: "2027-01-02T00:00:00Z",
  items: [{
    market: "share", kind: "share_daily", sourceId: "s", label: "Blue", count: 1, state: "pending",
    grossUnits: "129600000", refundedUnits: "8640000", commissionUnits: "11232000", netUnits: "109728000",
  }],
};

test("daily earnings show the UTC date, positive markets and the source calculation in both locales", () => {
  assert.equal(zh.day(day).parts, "Share $12.70 · Token $5.39");
  assert.equal(en.day(day).date, "Dec 25, 2026");
  assert.equal(en.day({ ...day, clientUnits: "8640000" }).parts, "Share $12.70 · Client $1.00 · Token $5.39");
  const item = day.items[0];
  assert.equal(zh.source(item), "Share 按天订阅");
  assert.equal(en.source(item), "Share daily subscription");
  const format = (units: string) => roundWalletUnits(units, 2);
  assert.equal(zh.formula(item, format), "总额 $15.00 − 退款 $1.00 − 平台服务费 $1.30 = $12.70");
  assert.equal(en.formula(item, format), "Gross $15.00 − refunds $1.00 − platform fee $1.30 = $12.70");
});

test("holds take precedence and only recorded credits show as credited", () => {
  assert.equal(zh.day(day).text, "1月2日 到账");
  assert.equal(en.day(day).text, "Arrives Jan 2");
  assert.equal(zh.day({ ...day, restrictedUnits: "1" }).text, "部分冻结");
  assert.equal(en.day({ ...day, restrictedUnits: day.netUnits }).text, "On hold");
  const paid = { ...day, pendingUnits: "0", creditedUnits: day.netUnits, unlockAt: null };
  assert.equal(en.day(paid).text, "Credited");
  assert.equal(zh.day(paid).text, "已到账");
  assert.equal(zh.day({ ...paid, items: [{ ...day.items[0], state: "refunded" }] }).text, "已退款");
});

test("the next credit uses its UTC day and is omitted when nothing is pending", () => {
  const next = { amountUnits: "62208000", at: "2027-01-02T00:00:00Z" };
  assert.equal(zh.next(null), "收入满 7 天自动计入平台余额，不再收费。");
  assert.equal(zh.next(next), "下一笔 $7.20 于 1月2日 到账。" + zh.next(null));
  assert.equal(en.next(next), "Your next credit of $7.20 arrives on Jan 2. " + en.next(null));
});

test("refresh replaces a day without duplicating it or losing older pages", () => {
  const older = { ...day, day: "2026-11-01" };
  const fresh = { ...day, pendingUnits: "0", creditedUnits: day.netUnits };
  assert.deepEqual(mergeIncomeDays([day, older], [fresh]), [fresh, older]);
});

test("current UI has no external payout or manual earning-credit actions", () => {
  const source = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");
  for (const p of ["../components/dashboard/provider-finance-panel.tsx", "../components/dashboard/platform-wallet-panel.tsx",
    "../components/settings/market-payment-channels-panel.tsx", "./market-wallet-api.ts"]) {
    assert.doesNotMatch(source(p), /EarningWalletConversion|requestMarketProviderWithdrawal|saveMarketProviderDestination|MarketFinanceTransfersPanel|canWithdraw/);
  }
  assert.equal(existsSync(new URL("../components/dashboard/earning-wallet-conversion.tsx", import.meta.url)), false);
  assert.match(source("../components/dashboard/provider-finance-panel.tsx"), /href="\/account\/wallet\/"/);
  assert.match(source("../app/(dashboard)/account/provider-settings/page.tsx"), /<AccountProviderCenter/);
  assert.match(source("../components/dashboard/account-provider-center.tsx"), /tab === "income" \? <ProviderFinancePanel/);
  assert.doesNotMatch(source("../components/dashboard/share-market/paid-offer-readiness.tsx"), /finance\.destination|usableAt/);
});
