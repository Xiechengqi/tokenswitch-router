import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { interpolate, messages, type AppLocale } from "./i18n-all";
import { financeHoldKey, isOpenTopup, isUncreatedTopup, unitsToDollarInput, upcomingStatus } from "./wallet-view";
import type { MarketWalletTopup, MarketWalletTransaction, UpcomingCharge } from "./market-wallet-api";
import {
  ledgerAmount, ledgerCategory, ledgerEntryKey, ledgerFilters, ledgerHref, ledgerTime, refreshLedger, shareRefundSubtitle, shortfallAfter,
  type LedgerFilter,
} from "./wallet-ledger";
import { walletMessagesEn, walletMessagesZh } from "./wallet-messages";
import { shareRentMessagesEn, shareRentMessagesZh } from "./share-rent-messages";

test("top-up coverage and partial arrival messages ship in both catalogs with matching placeholders", () => {
  const en = { ...walletMessagesEn, ...shareRentMessagesEn };
  const zh = { ...walletMessagesZh, ...shareRentMessagesZh };
  const fields = (text: string) => text.match(/\{\w+\}/g)?.sort() ?? [];
  for (const key of [
    "walletPage.topupCoveredFee", "walletPage.topupCovered", "walletPage.topupShort", "walletPage.topupUse",
    "walletPage.topupLimit", "walletPage.topupCoinRate", "shareRent.topup.arrivedOnce", "shareRent.topup.arrivedShort",
  ] as const) {
    assert.equal(messages.en[key], en[key]);
    assert.equal(messages["zh-CN"][key], zh[key]);
    assert.deepEqual(fields(en[key]), fields(zh[key]), key);
  }
  assert.equal(zh["walletPage.topupShort"], "到账 {credit}，还差 {missing}。");
  assert.equal(en["shareRent.topup.arrivedShort"], "Arrived, but still {missing} short.");
  assert.equal(zh["shareRent.topup.arrivedShort"], "已到账，还差 {missing}。");
});

test("send-back prefill converts ledger units to a dollar amount", () => {
  assert.equal(unitsToDollarInput("8640000"), "1.00");
  assert.equal(unitsToDollarInput(String(86_400n * 1234n)), "12.34");
  assert.equal(unitsToDollarInput("86399"), "0.00");
});

test("a top-up the gateway never confirmed is not shown as a payment being confirmed", () => {
  const order = (status: string) => ({ status }) as MarketWalletTopup;
  assert.equal(isUncreatedTopup(order("create_unknown")), true);
  for (const status of ["creating", "pending", "verifying", "review_required", "credited", "expired"]) assert.equal(isUncreatedTopup(order(status)), false, status);
  for (const catalog of [messages.en, messages["zh-CN"]]) for (const key of ["walletPage.topupUncreated", "walletPage.topupUncreatedNote", "walletPage.topupState.uncreated"] as const) {
    assert.ok(catalog[key]);
    assert.doesNotMatch(catalog[key], /automatically once|确认后自动到账/);
  }
});

test("only top-ups that need the buyer or are still confirming are open", () => {
  const base = { id: "o", status: "pending", buyerAbandonedAt: null } as unknown as MarketWalletTopup;
  const view = (state: string) => ({ ...base, buyerView: { state, canPay: false, canClose: false, payUntil: null } }) as MarketWalletTopup;
  assert.equal(isOpenTopup(view("awaiting_payment")), true);
  assert.equal(isOpenTopup(view("confirming")), true);
  assert.equal(isOpenTopup({ ...view("confirming"), buyerAbandonedAt: "2026-11-20T00:00:00Z" }), false, "a stopped top-up stays out of the way");
  assert.equal(isOpenTopup(view("credited")), false);
  assert.equal(isOpenTopup(view("closed")), false);
});

const usage = "/token-market/?view=usage";
const daily = "/share-market/?view=mine&daily=sub%2F1";
const seat = "/share-market/?view=catalog&scope=mine&subscriptionId=sub%2F1";
const client = "/client-market/?view=catalog&scope=mine&recordId=sub%2F1";
const income = "/account/provider-settings/?tab=income";

test("spending shows only the first worsened renewal and its exact gap", () => {
  const share: UpcomingCharge = {
    atMs: 1, kind: "share_renewal", title: "studio-pro", targetId: "sub/1",
    amountUnits: "388800000", remainingUnits: "216000000",
  };
  const lease: UpcomingCharge = {
    ...share, atMs: 2, kind: "client_renewal", title: "east", amountUnits: "172800000", remainingUnits: "43200000",
  };
  const items = [share, lease];
  assert.equal(ledgerHref(share), daily);
  assert.equal(ledgerHref(lease), client);
  assert.equal(ledgerHref({ ...share, kind: "share_seat_renewal" }), seat);
  assert.equal(shortfallAfter([], 1n), undefined);
  assert.equal(shortfallAfter(items, 43_200_000n), undefined);
  assert.deepEqual(shortfallAfter(items, 43_200_001n), { item: lease, missing: "1" });
  assert.deepEqual(shortfallAfter(items, 216_000_020n), { item: share, missing: "20" });
  const short = { ...lease, remainingUnits: "-4" };
  assert.equal(shortfallAfter([short], 0n), undefined);
  assert.equal(shortfallAfter([short], -2n), undefined);
  assert.deepEqual(shortfallAfter([short], 1n), { item: short, missing: "5" });
});

test("each bill has buyer-facing English and Chinese names, a filter and a destination", () => {
  assert.deepEqual(ledgerFilters, ["all", "token", "share", "client", "topup", "transfer", "voucher"]);
  const cases: [string, LedgerFilter, string | null][] = [
    ["token_usage", "token", usage],
    ["token_refund", "token", usage],
    ["token_income", "token", "/token-market/?view=selling&tab=earnings"],
    ["share_payment", "share", daily],
    ["share_renewal", "share", daily],
    ["share_expand", "share", daily],
    ["share_whole", "share", daily],
    ["share_whole_renewal", "share", daily],
    ["share_group", "share", daily],
    ["share_group_renewal", "share", daily],
    ["share_refund", "share", daily],
    ["share_down_refund", "share", daily],
    ["share_unused_refund", "share", daily],
    ["share_claim_refund", "share", daily],
    ["share_income", "share", "/share-market/?view=selling"],
    ["share_seat", "share", seat],
    ["share_seat_renewal", "share", seat],
    ["share_seat_refund", "share", seat],
    ["share_addon", "share", seat],
    ["share_addon_refund", "share", seat],
    ["share_usage", "share", seat],
    ["share_compensation", "share", income],
    ["client_payment", "client", client],
    ["client_renewal", "client", client],
    ["client_usage", "client", client],
    ["client_refund", "client", client],
    ["client_compensation", "client", "/client-market/?view=selling"],
    ["service_payment", "all", null],
    ["service_renewal", "all", null],
    ["service_usage", "all", null],
    ["service_refund", "all", null],
    ["client_reclaim_pay", "client", client],
    ["service_dispute", "share", seat],
    ["service_dispute", "client", client],
    ["service_dispute", "all", null],
    ["earning_conversion", "all", income],
    ["earning_conversion", "client", income],
    ["topup", "topup", "/wallet-checkout/?topup=sub%2F1"],
    ["topup_reversal", "topup", null],
    ["external_refund", "all", null],
    ["transfer_in", "transfer", null],
    ["transfer_out", "transfer", null],
    ["transfer_return_in", "transfer", null],
    ["transfer_return_out", "transfer", null],
    ["legacy_trade", "transfer", null],
    ["voucher_issue", "voucher", null],
    ["voucher_redeem", "voucher", null],
    ["reserved", "all", null],
    ["released", "all", null],
    ["other", "all", null],
  ];
  const names = Object.keys(walletMessagesEn).filter((key) => key.startsWith("walletPage.entry."));
  assert.deepEqual(new Set(cases.map(([kind]) => ledgerEntryKey(kind))), new Set(names));
  for (const [kind, filter, href] of cases) {
    const market = filter === "token" || filter === "client" || filter === "share" ? filter : null;
    const entry = { kind, market, targetId: "sub/1" };
    const key = ledgerEntryKey(kind);
    assert.equal(key, `walletPage.entry.${kind}`);
    assert.match(walletMessagesEn[key], /[a-z]/i, kind);
    assert.match(walletMessagesZh[key], /[\u4e00-\u9fff]/, kind);
    assert.doesNotMatch(walletMessagesEn[key], /\b(hold|capture|supplement|lot|batch)\b/i);
    assert.doesNotMatch(walletMessagesZh[key], /结算批次/);
    assert.equal(ledgerCategory(entry), filter, kind);
    assert.equal(ledgerHref(entry), href, kind);
  }
  assert.equal(walletMessagesZh[ledgerEntryKey("token_usage")], "Token 用量");
  assert.equal(walletMessagesZh[ledgerEntryKey("share_expand")], "Share 扩容");
  assert.equal(walletMessagesEn[ledgerEntryKey("future_kind")], "Wallet adjustment");
  assert.equal(walletMessagesZh[ledgerEntryKey("future_kind")], "钱包调整");
  assert.equal(ledgerHref({ kind: "future_kind", market: null, targetId: "https://example.org" }), null);
});

test("daily Share refunds name the cause in both catalogs and open the buyer's subscriptions", () => {
  for (const [kind, en, zh] of [
    ["share_down_refund", "Share downtime refund", "Share 中断退款"],
    ["share_unused_refund", "Refund for unused Share days", "Share 没用的天数退款"],
    ["share_claim_refund", "Share claim refund", "Share 申诉退款"],
  ]) {
    const key = ledgerEntryKey(kind);
    assert.equal(walletMessagesEn[key], en);
    assert.equal(walletMessagesZh[key], zh);
    assert.equal(messages.en[key], en);
    assert.equal(messages["zh-CN"][key], zh);
    assert.equal(ledgerCategory({ kind, market: null }), "share");
  }
  assert.equal(ledgerHref({ kind: "share_down_refund", targetId: null }), "/share-market/?view=mine");
});

test("Share refund subtitles distinguish service and posting days and omit missing parts", () => {
  const subtitle = (locale: AppLocale, kind: string, title: string | null, detail: MarketWalletTransaction["detail"]) =>
    shareRefundSubtitle({ kind, title, detail }, locale, (key, values) => interpolate(messages[locale][key], values));
  const day = "2027-01-01";
  const serviceDay = "2026-12-31";
  const single = { day, serviceDay, downSeconds: 45 };
  const many = { day, serviceDay, shares: 5 };
  const unused = { day: "2026-12-28", days: 17 };
  const claim = { day: "2026-12-30", serviceDay: "2026-12-27" };
  assert.equal(subtitle("zh-CN", "share_down_refund", "grok-heavy--dailynode", single), "grok-heavy--dailynode · 12月31日中断 45 秒 · 1月1日退回");
  assert.equal(subtitle("en", "share_down_refund", "grok-heavy--dailynode", single), "grok-heavy--dailynode · Down 45 sec on Dec 31 · Refunded Jan 1");
  assert.equal(subtitle("zh-CN", "share_down_refund", null, many), "5 份 Share · 12月31日有中断 · 1月1日退回");
  assert.equal(subtitle("en", "share_down_refund", null, many), "5 Shares · Downtime on Dec 31 · Refunded Jan 1");
  assert.equal(subtitle("zh-CN", "share_unused_refund", "claude-five--dailynode", unused), "claude-five--dailynode · 17 天没用 · 12月28日退回");
  assert.equal(subtitle("en", "share_unused_refund", "claude-five--dailynode", unused), "claude-five--dailynode · 17 unused days · Refunded Dec 28");
  assert.equal(subtitle("zh-CN", "share_claim_refund", "claude-five--dailynode", claim), "claude-five--dailynode · 12月27日的申诉 · 12月30日退回");
  assert.equal(subtitle("en", "share_claim_refund", "claude-five--dailynode", claim), "claude-five--dailynode · Claim for Dec 27 · Refunded Dec 30");
  assert.equal(subtitle("en", "share_unused_refund", null, { days: 1 }), "1 unused day");
  assert.equal(subtitle("zh-CN", "share_down_refund", null, { serviceDay }), "12月31日有中断");
  assert.equal(subtitle("zh-CN", "share_down_refund", null, { downSeconds: 65 }), "1 分钟 5 秒");
  assert.equal(subtitle("en", "share_down_refund", "studio", { serviceDay, downSeconds: -1 }), "studio · Downtime on Dec 31");
  assert.equal(subtitle("en", "share_unused_refund", "studio", { days: -1, day: "invalid" }), "studio");
  assert.equal(subtitle("en", "share_claim_refund", null, { day }), "Refunded Jan 1");
  assert.equal(subtitle("zh-CN", "share_refund", "studio", { day }), null);
  assert.equal(subtitle("en", "share_income", null, { day }), null);
});

test("amounts show direction, rounded cents and a precise hover value, including tiny charges", () => {
  assert.deepEqual(ledgerAmount("9030407", "en"), {
    incoming: true, text: "+$1.05", exact: "+$1.045185",
  });
  assert.equal(ledgerAmount("-864000", "zh-CN").text, "−$0.10");
  assert.equal(ledgerAmount("86400", "zh-CN").text, "+$0.01");
  assert.equal(ledgerAmount("-43200", "en").text, "−$0.005");
  assert.equal(ledgerAmount("864", "en").text, "+$0.0001");
  assert.equal(ledgerAmount("-1", "en").text, "−<$0.000001");
});

test("daily totals keep their UTC date, individual payments include the local time", () => {
  const createdAt = "2026-10-01T00:00:00Z";
  const day = { createdAt, detail: { day: "2026-10-01" } };
  assert.equal(ledgerTime(day, "en", new Date("2026-12-26T00:00:00Z")), "Oct 1");
  assert.equal(ledgerTime(day, "zh-CN", new Date("2026-12-26T00:00:00Z")), "10月1日");
  assert.equal(ledgerTime(day, "en", new Date("2027-01-02T00:00:00Z")), "Oct 1, 2026");
  assert.match(ledgerTime({ createdAt, detail: {} }, "en"), /\d+:\d+/);
});

test("refresh replaces whole days even when a new journal represents the same bill", () => {
  const row = (id: string, day: string): MarketWalletTransaction => ({
    id, createdAt: day + "T00:00:00Z", detail: { day }, market: "token", kind: "token_usage",
    title: null, targetId: null, sourceKind: "token_order", action: "capture",
    deltaUnits: "-100", heldDeltaUnits: "-100",
  });
  const old = row("old", "2026-10-04");
  const earlier = row("earlier", "2026-09-30");
  const current = { items: [old, earlier], nextCursor: "2026-09-30" };
  const latest = { ...old, id: "latest", deltaUnits: "-200" };
  const fresh = { items: [latest], nextCursor: "2026-10-04" };
  assert.deepEqual(refreshLedger(current, fresh), { items: [latest, earlier], nextCursor: "2026-09-30" });
  const gap = { items: [row("new", "2026-10-06")], nextCursor: "2026-10-06" };
  assert.equal(refreshLedger(current, gap), gap);
  const end = { items: [latest], nextCursor: null };
  assert.equal(refreshLedger(current, end), end);
});

test("account and site-wide holds explain the pause and how it ends", () => {
  assert.equal(financeHoldKey(null), null);
  const sinceAt = "2026-12-29T00:00:00Z";
  const account = financeHoldKey({ sinceAt, siteWide: false, earningsOnly: false });
  const site = financeHoldKey({ sinceAt, siteWide: true, earningsOnly: false });
  assert.ok(account && site);
  assert.match(messages.en[account], /your account.*let you know/);
  assert.match(messages.en[site], /across the platform.*resume automatically/);
  const earnings = financeHoldKey({ sinceAt, siteWide: false, earningsOnly: true });
  assert.ok(earnings);
  assert.equal(messages["zh-CN"][account], "正在核对你账户的一笔账目，余额不受影响。API 照常使用，Share 照常续订，也可以充值。核对期间不能转账、买卖或兑换卡密，也不能新买 Share 或 Client。核对完会通知你。");
  assert.equal(messages.en[account], "We’re checking a transaction on your account. Your balance isn’t affected. API calls, Share renewals and top-ups keep working. Transfers, vouchers and new Share or Client purchases are paused. We’ll let you know when the check is complete.");
  assert.equal(messages["zh-CN"][site], "平台正在核对账目，余额不受影响。API 照常使用，Share 照常续订，也可以充值。核对期间不能转账、买卖或兑换卡密，也不能新买 Share 或 Client。核对完会自动恢复。");
  assert.equal(messages.en[site], "We’re checking payment records across the platform. Your balance isn’t affected. API calls, Share renewals and top-ups keep working. Transfers, vouchers and new Share or Client purchases are paused. They’ll resume automatically when the check is complete.");
  assert.equal(messages["zh-CN"][earnings], "正在核对你的一笔收入，金额不会变。核对期间收入先不转入余额，Share 和 Client 暂不接新买家。Token 照常卖，已有买家照常使用。充值、转账和购买不受影响。核对完会通知你。");
  assert.equal(messages.en[earnings], "We’re checking some of your earnings. The amount won’t change. Until we finish, earnings won’t be added to your balance and your Share and Client listings won’t take new buyers. Token sales and current buyers aren’t affected. Top-ups, transfers and purchases still work. We’ll let you know when the check is complete.");
  assert.match(messages.en[earnings], /Top-ups, transfers and purchases still work/);
});

test("upcoming charges offer a top-up exactly when the forecast falls short", () => {
  const zh = messages["zh-CN"];
  assert.equal(zh[upcomingStatus(null).key], "够用");
  assert.equal(messages.en[upcomingStatus(null).key], "Your balance covers all charges");
  assert.equal(upcomingStatus(null).showTopup, false);
  const status = upcomingStatus(123);
  assert.match(zh[status.key], /还差\W*\{amount\}/);
  assert.match(messages.en[status.key], /\{amount\}/);
  assert.equal(status.showTopup, true);
  for (const catalog of [zh, messages.en]) assert.equal(Object.hasOwn(catalog, "marketWallet.upcoming.held"), false);
});

test("every critical code in the Router has both case labels", () => {
  const source = readFileSync(new URL("../../src/market_reconcile.rs", import.meta.url), "utf8");
  const list = source.match(/const CRITICAL_CODES:[^=]+=\s*&\[([^\]]+)\]/)?.[1];
  assert.ok(list);
  const codes = [...list.matchAll(/"([a-z_0-9]+)"/g)];
  assert.ok(codes.length >= 31);
  for (const [, code] of codes) {
    const key = `settings.marketFinance.case.${code}` as keyof typeof messages.en;
    assert.match(messages.en[key], /[a-zA-Z] /, code);
    assert.match(messages["zh-CN"][key], /[一-龥]/, code);
  }
});
