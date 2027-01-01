import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync, existsSync } from "node:fs";
import { interpolate, messages, type AppLocale } from "./i18n-all";
import { incomeText, mergeIncomeDays } from "./earning-settlement";
import type { MarketProviderHold, MarketProviderIncomeDay } from "./market-wallet-api";
import { roundWalletUnits } from "./market-wallet-money";

const text = (locale: AppLocale, now = Date.UTC(2027, 0, 1, 23, 59)) =>
  incomeText(locale, (key, values) => interpolate(messages[locale][key], values), now);
const en = text("en");
const zh = text("zh-CN");
const day: MarketProviderIncomeDay = {
  day: "2026-12-25", netUnits: "156297600", shareUnits: "109728000", clientUnits: "0", tokenUnits: "46569600",
  creditedUnits: "0", pendingUnits: "156297600", restrictedUnits: "0", unlockAt: "2027-01-02T00:00:00Z",
  items: [{
    market: "share", kind: "share_daily", sourceId: "s", label: "Blue", count: 1, state: "pending",
    grossUnits: "129600000", refundedUnits: "8640000", commissionUnits: "11232000", netUnits: "109728000",
    pendingUnits: "109728000", restrictedUnits: "0", unlockAt: "2027-01-02T00:00:00Z",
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

test("downtime payments have their own line with no extra fee", () => {
  const item = { ...day.items[0], kind: "platform_cover", netUnits: "864000" };
  assert.equal(zh.source(item), "平台停机补给你");
  assert.equal(en.source(item), "Platform downtime payment");
  assert.equal(zh.formula(item, units => roundWalletUnits(units, 2)), "+$0.10");
});

test("a Client downtime payment names the machine and is already credited", () => {
  const item = { ...day.items[0], market: "client", kind: "platform_cover", label: "east",
    state: "credited", pendingUnits: "0", unlockAt: null } as const;
  assert.deepEqual(zh.headings(item), ["平台停机补给你", "east"]);
  assert.deepEqual(en.headings(item), ["Platform downtime payment", "east"]);
  assert.equal(en.state(item).tone, "success");
});

test("holds take precedence and only recorded credits show as credited", () => {
  assert.equal(zh.day(day).text, "1月2日 到账");
  assert.equal(en.day(day).text, "Arrives Jan 2");
  for (const row of [day, day.items[0]]) {
    const partial = { ...row, restrictedUnits: "22689", pendingUnits: String(BigInt(row.netUnits) - 22689n) };
    assert.equal(zh.state(partial).text, "冻结 <$0.01 · 其余 1月2日到账");
    assert.equal(en.state(partial).text, "<$0.01 on hold · Rest arrives Jan 2");
    assert.equal(zh.state({ ...partial, pendingUnits: "8640000" }).text, "冻结 <$0.01 · 1月2日到账 $1.00");
    const credited = { ...row, restrictedUnits: "9629538", pendingUnits: "0", unlockAt: null };
    assert.equal(zh.state(credited).text, "冻结 $1.11 · 其余已到账");
    assert.equal(en.state(credited).text, "$1.11 on hold · Rest credited");
    const held = { ...credited, restrictedUnits: row.netUnits };
    assert.equal(zh.state(held).text, "冻结");
    assert.equal(en.state(held).text, "On hold");
  }
  const paid = { ...day, pendingUnits: "0", creditedUnits: day.netUnits, unlockAt: null };
  assert.equal(en.day(paid).text, "Credited");
  assert.equal(zh.day(paid).text, "已到账");
  assert.equal(zh.day({ ...paid, items: [{ ...day.items[0], state: "refunded" }] }).text, "已退款");
});

const units = (cents: number) => String(cents * 86_400);
const arrival = (date: string, cents = 100) => ({ date, amountUnits: units(cents) });

test("daily and source badges show each of two amounts, then a range for three or more dates", () => {
  const two = [arrival("2027-01-07", 17), arrival("2027-01-08", 4003)];
  const three = [arrival("2027-01-02", 539), arrival("2027-01-03"), arrival("2027-01-06")];
  for (const row of [day, day.items[0]]) {
    const one = { ...row, creditedUnits: "0", pendingUnits: units(4003), arrivals: [two[1]] };
    assert.equal(zh.state(one).text, "1月8日 到账");
    assert.equal(en.state(one).text, "Arrives Jan 8");
    const both = { ...one, pendingUnits: units(4020), arrivals: two };
    assert.equal(zh.state(both).text, "1月7日 $0.17 · 1月8日 $40.03 到账");
    assert.equal(en.state(both).text, "$0.17 Jan 7 · $40.03 Jan 8");
    const many = { ...one, pendingUnits: units(739), arrivals: three };
    assert.equal(zh.state(many).text, "1月2日–1月6日 分 3 批到账");
    assert.equal(en.state(many).text, "3 credits, Jan 2–Jan 6");
  }
});

test("partial credits show the remaining dates, including when another part is frozen", () => {
  for (const row of [day, day.items[0]]) {
    const partial = { ...row, netUnits: units(2733), creditedUnits: units(2190),
      pendingUnits: units(543), arrivals: [arrival("2027-01-04", 543)] };
    assert.equal(zh.state(partial).text, "已到 $21.90 · 其余 1月4日 到账");
    assert.equal(en.state(partial).text, "$21.90 credited · rest arrives Jan 4");
    const split = { ...partial, arrivals: [arrival("2027-01-02"), arrival("2027-01-04", 443)] };
    assert.equal(zh.state(split).text, "已到 $21.90 · 其余 1月2日–1月4日 分 2 批到账");
    assert.equal(en.state(split).text, "$21.90 credited · 2 more credits, Jan 2–Jan 4");
    const held = { ...partial, restrictedUnits: units(100), netUnits: units(2833) };
    assert.deepEqual(zh.state(held), { tone: "warning", text: "冻结 $1.00 · 已到 $21.90 · 其余 1月4日 到账" });
    assert.equal(en.state(held).text, "$1.00 on hold · $21.90 credited · rest arrives Jan 4");
  }
});

const overdue = [arrival("2026-12-30", 17), arrival("2026-12-31", 83)];

test("the header combines overdue days before choosing the list or the single credit sentence", () => {
  const next = { at: "2026-12-30T00:05:00Z", amountUnits: units(17) };
  const upcoming = [...overdue, arrival("2027-01-02", 250)];
  for (const income of [zh, en]) {
    const schedule = income.schedule(next, upcoming);
    assert.deepEqual(schedule.rows.map(row => [income.creditDate(row.date), row.amountUnits]), [
      [income === zh ? "处理中" : "Processing", units(100)],
      [income === zh ? "1月2日" : "Jan 2", units(250)],
    ]);
    assert.equal(schedule.text, income.next(null));
    assert.equal(schedule.amountUnits, undefined);

    const single = income.schedule(next, overdue);
    assert.deepEqual(single.rows, []);
    assert.equal(single.amountUnits, units(100));
    assert.equal(single.text, (income === zh ? "下一笔 $1.00 处理中。" : "Your next credit of $1.00 is processing. ") + income.next(null));
  }
});

test("daily and source badges separate processing from the remaining dates and amounts", () => {
  const jan2 = arrival("2027-01-02", 200);
  const jan4 = arrival("2027-01-04", 443);
  for (const row of [day, day.items[0]]) {
    const processing = { ...row, netUnits: units(100), pendingUnits: units(100), arrivals: overdue };
    assert.equal(zh.state(processing).text, "处理中");
    assert.equal(en.state(processing).text, "Processing");
    const credited = { ...processing, netUnits: units(2290), creditedUnits: units(2190) };
    assert.equal(zh.state(credited).text, "已到 $21.90 · 其余处理中");
    assert.equal(en.state(credited).text, "$21.90 credited · rest processing");
    const held = { ...processing, netUnits: units(150), restrictedUnits: units(50) };
    assert.equal(zh.state(held).text, "冻结 $0.50 · 其余处理中");
    assert.equal(en.state(held).text, "$0.50 on hold · rest processing");

    const one = { ...row, netUnits: units(543), pendingUnits: units(543), arrivals: [...overdue, jan4] };
    assert.equal(zh.state(one).text, "处理中 $1.00 · 其余 1月4日 到账");
    assert.equal(en.state(one).text, "$1.00 processing · rest arrives Jan 4");
    const two = { ...row, netUnits: units(743), pendingUnits: units(743), arrivals: [...overdue, jan2, jan4] };
    assert.equal(zh.state(two).text, "处理中 $1.00 · 其余 1月2日–1月4日 分 2 批到账");
    assert.equal(en.state(two).text, "$1.00 processing · 2 more credits, Jan 2–Jan 4");
    const partial = { ...one, netUnits: units(2733), creditedUnits: units(2190) };
    assert.equal(zh.state(partial).text, "已到 $21.90 · 处理中 $1.00 · 其余 1月4日 到账");
    assert.equal(en.state(partial).text, "$21.90 credited · $1.00 processing · rest arrives Jan 4");
    const all = { ...partial, netUnits: units(2783), restrictedUnits: units(50) };
    assert.equal(zh.state(all).text, "冻结 $0.50 · 已到 $21.90 · 处理中 $1.00 · 其余 1月4日 到账");
    assert.equal(en.state(all).text, "$0.50 on hold · $21.90 credited · $1.00 processing · rest arrives Jan 4");
  }
});

test("a hold alone also makes the two scheduled dates a remaining range", () => {
  const arrivals = [arrival("2027-01-07", 17), arrival("2027-01-08", 4003)];
  for (const row of [day, day.items[0]]) {
    const held = { ...row, netUnits: units(4120), restrictedUnits: units(100), pendingUnits: units(4020), arrivals };
    assert.equal(zh.state(held).text, "冻结 $1.00 · 其余 1月7日–1月8日 分 2 批到账");
    assert.equal(en.state(held).text, "$1.00 on hold · 2 more credits, Jan 7–Jan 8");
  }
});

test("UTC today stays separate from processing and pairs with a future date", () => {
  const today = arrival("2027-01-01", 17);
  const arrivals = [today, arrival("2027-01-02", 83)];
  for (const row of [day, day.items[0]]) {
    const both = { ...row, netUnits: units(100), pendingUnits: units(100), arrivals };
    assert.equal(zh.state(both).text, "今天 $0.17 · 1月2日 $0.83 到账");
    assert.equal(en.state(both).text, "$0.17 Today · $0.83 Jan 2");
    const remaining = { ...row, netUnits: units(117), pendingUnits: units(117), arrivals: [...overdue, today] };
    assert.equal(zh.state(remaining).text, "处理中 $1.00 · 其余今天到账");
    assert.equal(en.state(remaining).text, "$1.00 processing · rest arrives today");
  }
});

test("badges and the header use UTC today and never promise an overdue date", () => {
  const yesterday = arrival("2026-12-31");
  const today = arrival("2027-01-01");
  const row = { ...day, pendingUnits: units(100), arrivals: [today] };
  assert.equal(zh.day(row).text, "今天到账");
  assert.equal(en.day(row).text, "Arrives today");
  assert.equal(zh.day({ ...row, arrivals: [yesterday] }).text, "处理中");
  assert.equal(en.day({ ...row, arrivals: [yesterday] }).text, "Processing");
  const next = { at: "2026-12-31T23:58:00Z", amountUnits: units(100) };
  assert.equal(zh.next(next), "下一笔 $1.00 处理中。" + zh.next(null));
  assert.equal(en.next(next), "Your next credit of $1.00 is processing. " + en.next(null));
  const credits = [yesterday, today, arrival("2027-01-02")];
  assert.deepEqual(credits.map(a => zh.creditDate(a.date)), ["处理中", "今天", "1月2日"]);
  assert.deepEqual(credits.map(a => en.creditDate(a.date)), ["Processing", "Today", "Jan 2"]);
  assert.equal(zh.next(next, credits), zh.next(null));
  assert.equal(en.next(next, credits), en.next(null));
  const december = Date.UTC(2026, 11, 30);
  const across = { ...row, arrivals: credits, pendingUnits: units(300) };
  assert.equal(text("zh-CN", december).day(across).text, "12月31日–1月2日 分 3 批到账");
  assert.equal(text("en", december).day(across).text, "3 credits, Dec 31–Jan 2");
});

test("one header date keeps the next credit and old responses still use unlockAt and next.at", () => {
  const next = { amountUnits: units(100), at: "2027-01-01T23:59:59Z" };
  assert.equal(zh.next(next, [arrival("2027-01-01")]), "下一笔 $1.00 今天到账。" + zh.next(null));
  assert.equal(en.next(next, [arrival("2027-01-01")]), "Your next credit of $1.00 arrives today. " + en.next(null));
  assert.equal(zh.state(day.items[0]).text, "1月2日 到账");
  assert.equal(en.state(day.items[0]).text, "Arrives Jan 2");
  assert.equal(zh.day({ ...day, unlockAt: null }).text, "待到账");
  assert.equal(en.day({ ...day, unlockAt: null }).text, "Pending");
});

test("seller claims come first by deadline, with no action on reviews or expired claims", () => {
  const now = Date.UTC(2026, 11, 27);
  const hour = 3_600_000;
  const base: MarketProviderHold = { reasonKind: "claim", reasonRef: "late", lots: 1, heldUnits: "9629538",
    providerUserId: "seller", createdAt: "2026-12-27T00:00:00Z", label: "night-pro" };
  const claim: MarketProviderHold = { ...base, market: "share", claimId: "day/1", day: now / 86_400_000,
    problem: "unavailable", stage: "seller", deadlineMs: now + 61 * hour };
  const rows: MarketProviderHold[] = [
    { ...claim, reasonRef: "admin", stage: "owner", deadlineMs: undefined },
    { ...base, reasonKind: "review", reasonRef: "review", lots: 3 }, claim,
    { ...base, reasonKind: "new_kind", reasonRef: "unknown" },
    { ...claim, reasonRef: "soon", market: "token", claimId: "token/2", deadlineMs: now + hour },
  ];
  const cn = zh.holds(rows, now);
  const us = en.holds(rows, now);
  for (const list of [cn, us]) {
    assert.deepEqual(list.map(row => row.reasonRef), ["soon", "late", "admin", "review", "unknown"]);
    assert.equal(list[0].href, "/token-market/?view=selling&claim=token%2F2");
    assert.equal(list[1].href, "/share-market/?view=selling&claim=day%2F1");
    assert.ok(list.slice(2).every(row => !row.href));
  }
  assert.equal(cn[1].title, "night-pro · 12月27日 · 买家申诉：用不了或一直报错");
  assert.equal(cn[1].detail, "还剩 2 天 13 小时，不处理会自动退给买家");
  assert.equal(us[1].title, "night-pro · Dec 27 · Buyer claim · Unavailable or repeated errors");
  assert.match(us[1].detail!, /2 d 13 h left.*automatic refund/);
  assert.equal(cn[2].detail, "等站长裁定，你不用操作");
  assert.match(us[2].detail!, /site admin.*No action needed/);
  assert.equal(cn[3].title, "night-pro · 3 笔 Token 订单");
  assert.equal(cn[3].detail, "平台正在核对，核对完会解冻或退给买家");
  assert.equal(us[3].title, "night-pro · 3 Token orders");
  assert.match(us[3].detail!, /release the earnings or refund the buyer/);
  assert.equal(cn[4].title, "待核查冻结 · 1 笔收入");
  assert.equal(us[4].title, "Held for review · 1 earning lot(s)");
  assert.equal(zh.holds([claim], now + 61 * hour)[0].href, undefined);
  assert.equal(en.holds([{ ...base, reasonKind: "review" }], now)[0].title, "night-pro · 1 Token order");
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
