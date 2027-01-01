import assert from "node:assert/strict";
import test from "node:test";
import { ApiError } from "@/lib/api";
import { interpolate, messages } from "@/lib/i18n-all";
import sellerOutages from "@/lib/share-daily-outage.test.json";
import { localizedNotice } from "@/lib/user-notifications";
import { accessMessage, buyerCause, changeText, closeListingDescription, customSourceNotice, continuationMessage, departedReason, endingHint, endingNotice, endReason, explain, limitWarning, listingAdvice, nextPeriod, orderFailureNotice, orderWaitingNotice, startWaitNotice, outageMessage, outageReason, ownLimitText, renewalPause, renewalSummary, routerPerformance, sellingOutage, serviceFailure, shareReason, subscriptionOutage, uptimeText, weekUptime } from "./messages";
import { currentQuota, DAY, downFirst, HOUR, type ListingReason, type Offer, type OfficialLimits, type Subscription, type Words } from "./model";
import { subscriptionState } from "./subscription-state";

const zh: Words = (a) => a;
const en: Words = (_, b) => b;

test("the shop names spent credits only when the listing says so", () => {
  assert.equal(shareReason("quota_blocked", zh, "01:00", true), "账号的额度用完了，01:00 重置");
  assert.equal(shareReason("quota_blocked", en, "01:00", true), "The account has no credits left. They reset at 01:00");
  assert.equal(shareReason("quota_blocked", zh, undefined, true), "账号的额度用完了，暂时不能买");
  assert.equal(shareReason("quota_blocked", en, undefined, true), "The account has no credits left, so this cannot be bought right now");
  assert.equal(shareReason("quota_blocked", zh, "01:00"), "账号的官方限额用完，01:00 重置");
  assert.equal(shareReason("share_offline", en, undefined, true), "Offline right now");
});

test("a seller sees how credits recover without a purchase warning", () => {
  assert.equal(shareReason("quota_blocked", zh, undefined, true, "seller"), "账号的额度用完了，补充额度后会自动恢复");
  assert.equal(shareReason("quota_blocked", en, undefined, true, "seller"), "The account has no credits left. It recovers on its own once credits are added");
  assert.equal(shareReason("quota_blocked", zh, "01:00", true, "seller"), "账号的额度用完了，01:00 重置");
  assert.equal(shareReason("quota_blocked", zh, undefined, false, "seller"), "账号的官方限额用完，等上游重置");
});

const active = { kind: "paid", status: "active", outage: true, outageSinceMs: 0, outageReason: "offline" } as Subscription;

const reserved = { ...active, status: "pending", periodDays: 30, pending: {
  firstDay: 1, dailyUsd: 30, amountUnits: "155520000", scheduled: true, expand: false,
} } as const;

test("scheduled starts only wait during an outage in both languages", () => {
  const ready = { ...reserved, outage: false };
  for (const w of [zh, en]) {
    assert.equal(currentQuota(ready, false, w, () => "D1", DAY - 1), w("D1起 $30/天", "From D1: $30/day"));
    assert.equal(startWaitNotice(ready, DAY, w, String), undefined);
    assert.equal(currentQuota(ready, false, w, String, DAY), w("开通中", "Starting"));
    assert.equal(currentQuota({ ...reserved, outageReason: "share_offline" }, false, w, String, DAY),
      w("等你恢复后开始", "Starts when you restore service"));
  }
});

test("one notice covers a self-entered address and the request privacy", () => {
  const source = (expiresMs?: number) => ({
    custom: true as const, name: "Newbie",
    verification: expiresMs === undefined ? null : { models: ["gpt-6.1-terra"], explanation: "Checked by hand", expiresMs },
  });
  const notice = (w: Words, expiresMs?: number, trialUsd?: number) =>
    customSourceNotice(source(expiresMs), "PRIVACY", 1_000, (ms) => `D${ms}`, w, trialUsd);
  const unknown = "卖家自己填的接口地址，不是官方账号直连，本站无法确认背后是哪家。请求会经过卖家的设备，不要发送密码、密钥或保密资料。";
  assert.equal(notice(zh), unknown);
  assert.equal(notice(zh, undefined, 1), unknown + "建议先试用 $1。");
  assert.match(notice(en, undefined, 1), /cannot tell who is behind it.*Try it with \$1 first\.$/);
  assert.equal(notice(zh, 2_000, 1), "卖家自己填的接口地址，站长已核验（到 D2000）。PRIVACY");
  assert.equal(notice(en, 2_000), "The seller entered this API address. The site owner has checked it (until D2000). PRIVACY");
  // A check that has run out counts for nothing.
  assert.equal(notice(zh, 1_000), unknown);
});

test("platform waits name the platform and both cancellation dialogs stay neutral in both languages", () => {
  for (const w of [zh, en]) {
    const notice = startWaitNotice({ ...reserved, outageReason: "platform" }, DAY, w, String)!;
    assert.equal(notice.text, w("等待平台恢复", "Waiting for the platform to resume"));
    assert.equal(notice.description, w("订阅将结束，$18.00 全额退回钱包。恢复后不会再自动开通。",
      "The subscription will end and $18.00 will be available in your wallet again. It won’t start when service resumes."));
    assert.equal(startWaitNotice(reserved, DAY, w, String)!.description, notice.description);
    for (const outageReason of ["platform", "router_gap", "router_restart", "router_entry"]) {
      assert.equal(currentQuota({ ...reserved, outageReason }, false, w, String, DAY),
        w("平台恢复后开始", "Starts when the platform resumes"));
    }
  }
});

test("closing a listing without waiting orders keeps the original copy in both languages", () => {
  for (const w of [zh, en]) {
    assert.equal(closeListingDescription({ buyers: 0, whole: false }, w),
      w("不再接新订单。下架后不能恢复，只能重新上架。", "No new orders. This cannot be undone; you can list it again."));
    assert.equal(closeListingDescription({ buyers: 2, whole: false, orderWaiting: null }, w),
      w("不再接新订单。2 个买家用到各自到期为止，之后不续订。下架后不能恢复，只能重新上架。",
        "No new orders. 2 buyers keep it until their period ends and it does not renew. This cannot be undone."));
    const orderWaiting = { count: 0, amountUnits: "0", deadlineMs: null };
    assert.equal(closeListingDescription({ buyers: 1, whole: true, orderWaiting }, w),
      w("不再接新订单。租客用到到期为止，之后不续订。下架后不能恢复，只能重新上架。",
        "No new orders. 1 buyers keep it until their period ends and it does not renew. This cannot be undone."));
  }
});

test("closing a listing refunds some, all or whole Share waiting orders in both languages", () => {
  const one = { count: 1, amountUnits: reserved.pending.amountUnits, deadlineMs: null };
  const two = { count: 2, amountUnits: "311040000", deadlineMs: 2 * DAY };
  for (const w of [zh, en]) {
    assert.equal(closeListingDescription({ buyers: 2, whole: false, orderWaiting: one }, w),
      w("不再接新订单。1 个买家用到各自到期为止，之后不续订。1 笔在等的订单会取消，$18.00 退给买家。下架后不能恢复，只能重新上架。",
        "No new orders. 1 buyer keeps it until their period ends and it does not renew. 1 waiting order will be cancelled and $18.00 returned to the buyer. This cannot be undone."));
    assert.equal(closeListingDescription({ buyers: 2, whole: false, orderWaiting: two }, w),
      w("不再接新订单。2 笔在等的订单会取消，$36.00 退给买家。下架后不能恢复，只能重新上架。",
        "No new orders. 2 waiting orders will be cancelled and $36.00 returned to the buyers. This cannot be undone."));
    assert.equal(closeListingDescription({ buyers: 1, whole: true, orderWaiting: one }, w),
      w("不再接新订单。1 笔在等的订单会取消，$18.00 退给买家。下架后不能恢复，只能重新上架。",
        "No new orders. 1 waiting order will be cancelled and $18.00 returned to the buyer. This cannot be undone."));
  }
});

test("buyer cards offer cancellation only after a scheduled start and omit platform deadlines in both languages", () => {
  for (const w of [zh, en]) {
    const at = (ms: number) => { assert.equal(ms, 2 * DAY); return "12/31 08:00"; };
    assert.equal(startWaitNotice(reserved, DAY - 1, w, at), undefined);
    assert.equal(startWaitNotice({ ...reserved, pending: { ...reserved.pending, scheduled: false } }, DAY, w, at), undefined);
    assert.equal(startWaitNotice({ ...reserved, status: "active" }, DAY, w, at), undefined);
    const notice = startWaitNotice(reserved, DAY, w, at)!;
    assert.equal(notice.tone, "warn");
    assert.equal(notice.text, w("等待卖家恢复", "Waiting for the seller to restore service"));
    assert.equal(notice.action, w("不等了，退回", "Cancel and release funds"));
    assert.ok(notice.title.includes(w("算满 30 天", "full 30 days")));
    assert.ok(notice.detail.includes("12/31 08:00"));
    assert.ok(notice.detail.includes(w("$18.00 已冻结，没有扣款。", "$18.00 is reserved. You haven’t been charged.")));
    assert.ok(notice.description.includes("$18.00"));
    const platform = startWaitNotice({ ...reserved, outageReason: "platform", periodDays: 7 }, 3 * DAY, w, at)!;
    assert.doesNotMatch(platform.detail, /12\/31|08:00/);
    assert.ok(platform.title.includes(w("7 天", "7 days")));
  }
});

test("seller cards total waiting orders and replace past start dates in the buyer list in both languages", () => {
  const orderWaiting = { count: 2, amountUnits: "311040000", deadlineMs: 2 * DAY };
  assert.equal(orderWaitingNotice({ orderWaiting }, zh, () => "12月31日 08:00"), "2 笔已付款的订单在等，共 $36.00，最晚 12月31日 08:00 前恢复");
  assert.equal(orderWaitingNotice({ orderWaiting }, en, () => "Dec 31 08:00"), "2 paid orders are waiting, totaling $36.00. Restore service by Dec 31 08:00.");
  for (const w of [zh, en]) {
    assert.equal(orderWaitingNotice({}, w, String), undefined);
    assert.doesNotMatch(orderWaitingNotice({ orderWaiting: { ...orderWaiting, deadlineMs: null } }, w, String)!, /最晚|Restore/);
    assert.match(currentQuota(reserved, false, w, () => "tomorrow", DAY - 1), /tomorrow/);
    assert.equal(currentQuota(reserved, true, w, String, DAY), w("等你恢复后开始", "Starts when you restore service"));
    const orderFailure = { atMs: DAY, reason: "start_unavailable", amountUnits: "155520000" } as const;
    assert.ok(orderFailureNotice({ orderFailure }, DAY, w, String)?.includes(w("Share 24 小时没有恢复", "The Share did not recover within 24 hours")));
  }
});

test("waiting cancellations, expiry and stale cancellation errors have bilingual explanations", () => {
  for (const w of [zh, en]) {
    assert.equal(endReason("start_unavailable", w), w("等了 24 小时，卖家的 Share 一直不可用，没有扣款", "The seller’s Share was unavailable for 24 hours. You weren’t charged."));
    assert.equal(endReason("start_cancelled", w), w("你取消了等待，款项已全额退回", "You cancelled before activation. The full amount was released."));
    assert.equal(explain(new ApiError(409, "", "DAILY_NOT_WAITING", {}), w),
      w("订单不在等待开通中，请刷新订阅。", "This order isn’t waiting to start. Refresh your subscription."));
  }
});

test("listing warnings explain both activation failures and disappear after success or seven days", () => {
  for (const [reason, cn, english] of [
    ["client_refused", "Client 拒绝了开通", "The Client refused activation"],
    ["client_silent", "Client 10 分钟没有回应", "The Client did not respond for 10 minutes"],
  ] as const) {
    const offer = { orderFailure: { atMs: DAY, reason, amountUnits: "155520000" } };
    assert.equal(orderFailureNotice(offer, DAY, zh, () => "12月29日"),
      `12月29日 有一笔订单没开通：${cn}，$18.00 已退给买家。`);
    assert.equal(orderFailureNotice(offer, 8 * DAY, en, () => "Dec 29"),
      `An order could not be activated on Dec 29. ${english}. The buyer was refunded $18.00.`);
    for (const w of [zh, en]) {
      assert.equal(orderFailureNotice(offer, 8 * DAY + 1, w, String), undefined);
      assert.equal(orderFailureNotice({ orderFailure: null }, DAY, w, String), undefined);
      assert.equal(orderFailureNotice({}, DAY, w, String), undefined);
    }
  }
});

test("buyers can distinguish a refusal from no response in both languages", () => {
  assert.equal(endReason("client_refused", zh), "车主的 Client 没有接受，没有扣款");
  assert.equal(endReason("client_refused", en), "The seller’s Client declined the order. You were not charged.");
  assert.equal(endReason("client_silent", zh), "车主的 Client 没有响应，没有扣款");
  assert.match(endReason("client_silent", en), /did not answer.*nothing was charged/);
});

test("Router rates use the service sample and only private views explain excluded calls", () => {
  const speed = { model: "a", firstMsP50: 500, tokensPerSecP50: null, slow: false, timingSamples: 30, samples: 204, successMilli: 931 };
  assert.equal(routerPerformance(speed, zh), "Router 统计：近 7 天 204 次请求，成功 93.1%");
  assert.equal(routerPerformance(speed, en), "Router recorded 204 requests in the last 7 days with 93.1% success.");
  assert.equal(routerPerformance({ ...speed, samples: 19 }, zh), undefined);
  assert.equal(routerPerformance({ ...speed, successMilli: null }, en), undefined);
  assert.match(routerPerformance({ ...speed, samples: 20, successMilli: 0 }, zh)!, /20 次请求，成功 0%/);
  assert.equal(ownLimitText(97, true, zh), "另有 97 次因你自己的额度或并发已满，没有算进来");
  assert.match(ownLimitText(97, true, en)!, /97 more requests.*your quota or concurrency limit/);
  assert.equal(ownLimitText(97, false, zh), "买家自己的额度用完 97 次，不影响成功率");
  assert.match(ownLimitText(97, false, en)!, /Buyers.*97 times.*does not affect/);
  for (const w of [zh, en]) {
    assert.equal(ownLimitText(0, true, w), undefined);
    assert.equal(ownLimitText(0, false, w), undefined);
    assert.equal(ownLimitText(undefined, false, w), undefined);
  }
  assert.equal(serviceFailure({ code: "429", count: 10 }, zh), "429 上游限流 10 次");
  assert.equal(serviceFailure({ code: "429", count: 10 }, en), "429 upstream rate limits × 10");
  assert.match(serviceFailure({ code: "5xx", count: 4 }, zh), /5xx.*4 次/);
});

test("the short and full next period agree on price, consent, stops and shortfalls in both languages", () => {
  const s = { status: "active", nextDailyUsd: 30, nextPeriodDays: 30, periodEndMs: 26, lockedRateMilli: 100,
    renewal: { rateMilli: 100, amountUnits: "777600000", priced: true, needsConfirmation: false,
      termChanged: false, confirmed: false, declined: false, deadlineMs: null } } as Subscription;
  for (const locale of ["zh-CN", "en"] as const) {
    const w = locale === "zh-CN" ? zh : en;
    const period = (fields: Partial<Subscription> = {}, renewal: Partial<NonNullable<Subscription["renewal"]>> = {}) =>
      nextPeriod({ ...s, ...fields, renewal: { ...s.renewal!, ...renewal } }, w,
        (key, values) => interpolate(messages[locale][key], values), day => w(`1月${day}日`, `Jan ${day}`));
    const normal = period();
    assert.equal(normal.summary, w("1月26日续 30 天 $90.00", "Renews Jan 26 for 30 days at $90.00"));
    assert.equal(normal.text, w("每天 $30，30 天共 $90.00", "$30/day, $90.00 for 30 days"));
    assert.equal(normal.hint, w("自动续订", "Renews automatically"));
    assert.ok(!normal.shortfall);
    const whole = period({ whole: true, nextDailyUsd: 10 });
    assert.equal(whole.summary, normal.summary);
    assert.equal(whole.text, w("30 天 $90.00", "30 days $90.00"));
    assert.equal(period({}, { shortfallUnits: "1" }).shortfall, w("余额不够", "Insufficient balance"));
    for (const change of [{ rateMilli: 120 }, { termChanged: true }]) {
      const pending = period({}, { ...change, needsConfirmation: true });
      assert.equal(pending.hint, w("等待确认续订", "Waiting for renewal confirmation"));
      assert.ok(pending.summary.includes(pending.hint));
      assert.doesNotMatch(pending.summary, /\$|自动续订|Renews/);
      const later = period({}, { ...change, priced: false });
      assert.ok(later.summary.includes(w("到期前 3 天请你确认", "Confirm in the last 3 days")));
      assert.doesNotMatch(later.summary, /\$/);
    }
    for (const [stopped, reason] of [
      [period({ nextDailyUsd: 0 }), w("不续订，到期结束", "Cancelled at period end")],
      [period({}, { declined: true, shortfallUnits: "1" }), w("卖家不再续订，到期结束", "The seller will not renew. The subscription will end.")],
      [period({ status: "closing", nextDailyUsd: 0 }), w("不再续订", "No renewal")],
    ] as const) {
      assert.equal(stopped.text, reason);
      assert.ok(stopped.summary.includes(w("1月26日", "Jan 26")) && stopped.summary.includes(reason));
      assert.ok(!stopped.shortfall && !stopped.hint);
      assert.doesNotMatch(stopped.summary, /\$/);
    }
  }
});

test("the renewal row shows the server total, first short date and full funding gap", () => {
  const units = (cents: number) => String(cents * 86_400);
  const plan = { totalUnits: units(29280), availableUnits: units(31892), firstShortfallMs: null, shortfallUnits: "0" };
  assert.equal(renewalSummary(null, zh, String), undefined);
  assert.equal(renewalSummary(plan, zh, String)?.text, "未来一个月自动扣款 $292.80 · 可用余额 $318.92，够用");
  assert.equal(renewalSummary(plan, en, String)?.href, undefined);
  const short = { ...plan, availableUnits: units(25160), firstShortfallMs: 15, shortfallUnits: units(4120) };
  const row = renewalSummary(short, zh, (day) => `1月${day}日`)!;
  assert.match(row.text, /余额只够续到 1月15日，还差 \$41\.20/);
  assert.equal(row.action, "充值 $41.20");
  assert.equal(row.href, "/account/wallet/?amount=41.20&returnTo=%2Fshare-market%2F%3Fview%3Dmine");
  assert.match(renewalSummary(short, en, String)!.text, /First shortfall on 15/);
  const paused = { ...short, totalUnits: units(1320), availableUnits: units(880), pausedCount: 2, pausedUnits: units(16560), shortfallUnits: units(17000) };
  const both = renewalSummary(paused, zh, String)!;
  assert.equal(both.text, "2 份已暂停，等待扣款 $165.60 · 未来一个月自动扣款 $13.20 · 可用余额 $8.80，全部续上还差 $170.00");
  assert.match(both.href!, /amount=170\.00&/);
  assert.doesNotMatch(renewalSummary({ ...paused, totalUnits: "0" }, zh, String)!.text, /未来一个月/);
  assert.equal(renewalSummary({ ...paused, shortfallUnits: "0" }, zh, String)!.href, undefined);
});

test("new purchases explain the review without telling an API user to stop", () => {
  const error = new ApiError(503, "", "MARKET_FINANCE_HOLD", {});
  assert.equal(explain(error, zh), messages["zh-CN"]["walletError.MARKET_FINANCE_HOLD"]);
  assert.equal(explain(error, en), messages.en["walletError.MARKET_FINANCE_HOLD"]);
});

test("a pause offers the remaining gap only while the buyer needs to act", () => {
  const paused = (reason: string, gap = "108000000") => ({
    status: "renewing", renewal: { waitingReason: reason, shortfallUnits: gap, deadlineMs: 123, amountUnits: "388800000" },
  } as Subscription);
  const balance = renewalPause(paused("balance"), zh, String)!;
  assert.match(balance.title, /还差 \$12\.50/);
  assert.match(balance.detail, /123/);
  assert.match(balance.href!, /amount=12\.50&/);
  assert.match(renewalPause(paused("balance", "400000000"), zh, String)!.title, /连同先扣款的订阅还差/);
  assert.equal(renewalPause(paused("balance", "0"), en, String)?.href, undefined);
  assert.equal(renewalPause(paused("unavailable"), zh, String)?.href, undefined);
  const hold = renewalPause(paused("finance_hold"), zh, String)!;
  assert.match(hold.title, /平台正在核对资金.*不用充值/);
  assert.doesNotMatch(hold.title + hold.detail, /余额不够|123/);
  assert.equal(hold.href, undefined);
  assert.match(renewalPause(paused("finance_hold"), en, String)!.title, /No top-up/);
});

test("an interruption explains the seller's problem without repeating an exit or renewal notice", () => {
  const cn = subscriptionOutage(active, zh)!;
  assert.match(cn.title, /设置没错/);
  assert.match(cn.detail, /设备离线.*自动退款/);
  assert.equal(cn.action, "先用 Token 市场");
  assert.match(subscriptionOutage(active, en)!.detail, /offline.*refunds/);
  for (const change of [
    { outage: false }, { outageReason: undefined }, { exit: { allowed: true } },
    { status: "renewing" }, { status: "ended" }, { kind: "trial" },
  ]) assert.equal(subscriptionOutage({ ...active, ...change } as Subscription, zh), undefined);
});

test("official limits include a forecast only when the account is on course to run out", () => {
  const tight: OfficialLimits = {
    state: "tight", observedMs: 1, runsOutMs: 2,
    windows: [{ name: "seven_day", usedMilli: 860, resetsAtMs: 4 }],
  };
  const cn = { day: (n: number) => `1月${n}日`, at: (n: number) => `1月${n}日 23:24` };
  const us = { day: (n: number) => `Jan ${n}`, at: (n: number) => `Jan ${n} 23:24` };
  assert.equal(limitWarning(tight, zh, cn), "官方每周限额已用 86%，照现在的速度约 1月2日 用完，1月4日 23:24 重置");
  assert.match(limitWarning(tight, en, us)!, /86%.*weekly.*run out around Jan 2.*Jan 4 23:24/);
  const late = { ...tight, runsOutMs: null, windows: [{ name: "30_day", usedMilli: 920, resetsAtMs: 4 }] };
  assert.equal(limitWarning(late, zh, cn), "官方每月限额已用 92%，1月4日 23:24 重置");
  assert.equal(limitWarning(late, en, us), "92% of the official monthly limit used. Resets at Jan 4 23:24");
  assert.equal(limitWarning(null, zh, cn), undefined);
  assert.equal(limitWarning({ ...tight, state: "ok" }, en, us), undefined);
  assert.match(limitWarning(tight, zh, cn, "daily")!, /重置。用完后要等重置才能用，停用的时间自动退款。$/);
  assert.match(limitWarning(tight, en, us, "daily")!, /Downtime is refunded automatically/);
  assert.match(limitWarning(tight, zh, cn, "trial")!, /重置。用完后试用会停下，24 小时照常计时。$/);
  assert.doesNotMatch(limitWarning(tight, en, us, "trial")!, /refund/);
  assert.match(limitWarning(tight, zh, cn, "whole")!, /重置。用完要等重置，不算中断，不退款。$/);
  assert.match(limitWarning(tight, en, us, "whole")!, /does not count as downtime and is not refunded/);
  assert.match(limitWarning(tight, zh, cn, "seller")!, /买家在商店里也能看到/);
  assert.match(limitWarning(tight, en, us, "seller")!, /Buyers can see this in the shop/);
});

test("full accounts show a known reset without guessing one from a partial window", () => {
  const full: OfficialLimits = { state: "full", runsOutMs: null, observedMs: 1,
    windows: [{ name: "five_hour", usedMilli: 1000, resetsAtMs: 4 }] };
  const clock = { day: String, at: (n: number) => `Jan ${n} 23:24` };
  assert.equal(shareReason("quota_blocked", zh), "账号的官方限额用完，等上游重置");
  assert.match(shareReason("quota_blocked", en), /official limit.*Wait for it to reset/);
  assert.equal(limitWarning(full, zh, clock), "账号的官方限额用完，Jan 4 23:24 重置");
  assert.match(limitWarning(full, en, clock)!, /official limit.*resets at Jan 4 23:24/);
  const blocked = { ...full, windows: [{ name: "seven_day", usedMilli: 800, resetsAtMs: 5 }] };
  for (const w of [zh, en]) {
    assert.equal(limitWarning(blocked, w, clock), shareReason("quota_blocked", w));
    assert.match(limitWarning(blocked, w, clock, "seller", 6)!, /Jan 6 23:24/);
  }
});

test("the buyer sees the same recovery estimate on the card and in the notice only for quota", () => {
  const s = { ...active, outageReason: "quota" as const, outageResetMs: 4 };
  const p = { role: "buyer", reason: "quota", outageResetMs: 4 };
  for (const w of [zh, en]) {
    const at = (n: number) => w(`1月${n}日 23:24`, `Jan ${n} 23:24`);
    const expected = w("账号额度用完，预计 1月4日 23:24 恢复", "The seller's account is out of quota. Service should resume at Jan 4 23:24");
    const card = subscriptionOutage(s, w, at)!;
    assert.ok(card.detail.startsWith(expected));
    assert.equal(card.action, w("先用 Token 市场", "Use the Token Market"));
    assert.ok(outageMessage("share_daily_down", p, w, at)!.detail.startsWith(expected));
    assert.doesNotMatch(subscriptionOutage({ ...s, outageResetMs: null }, w, at)!.detail, /预计|resume|未知|unknown/);
    assert.doesNotMatch(outageMessage("share_daily_down", { ...p, reason: "account" }, w, at)!.detail, /23:24/);
  }
});

test("seller cards allow missing fields and use the affected count and known reset", () => {
  const offer = { outage: true, buyers: 9, affectedBuyers: 2 } as Offer;
  const at = (ms: number) => String(ms);
  assert.equal(sellingOutage(offer, HOUR, en, at), undefined);
  Object.assign(offer, { outageReason: "quota_blocked", outageSinceMs: 0, outageResetMs: 888 });
  assert.match(sellingOutage(offer, HOUR, zh, at)!.title, /额度用完.*1 小时.*2 位/);
  assert.match(sellingOutage(offer, HOUR, en, at)!.fix, /888/);
  assert.match(sellingOutage({ ...offer, outageReason: "required_app_disabled", outageResetMs: null }, HOUR, zh, at)!.fix, /API 开关/);
  const model = { ...offer, outageReason: "model_unavailable", outageResetMs: null };
  assert.equal(
    sellingOutage(model, HOUR, zh, at)!.fix,
    "在 Client 里检查上游账号和模型设置。修好后用自己的 Key 调一次这个 Share，成功后立即恢复；否则等下次检测，最多 30 分钟。",
  );
  assert.match(sellingOutage(model, HOUR, en, at)!.fix, /^Check the upstream account and model settings/);
  assert.equal(outageReason("model_unavailable", zh), "模型检测连续失败");
  assert.equal(outageReason("model_unavailable", en), "Model checks keep failing");
});

test("a seller is told when buyers have paid past the end of the account or the Share", () => {
  const day = (ms: number) => `D${ms / DAY}`;
  const offer = (kind: "account" | "share", atMs: number, buyers = 3) => ({ ending: { kind, atMs, buyers, lastEndMs: 27 * DAY } });
  assert.deepEqual(endingNotice(offer("account", 17 * DAY), 0, zh, day),
    { tone: "neutral", text: "账号套餐 D17 到期，3 位付费买家用到 D27。没开自动续费的话，请在那之前续上。" });
  assert.equal(endingNotice(offer("account", 17 * DAY), 14 * DAY - 1, zh, day)!.tone, "neutral");
  assert.equal(endingNotice(offer("account", 17 * DAY), 14 * DAY, zh, day)!.tone, "warn");
  assert.equal(endingNotice(offer("share", 5 * DAY), 0, zh, day)!.text,
    "这个 Share D5 到期，3 位付费买家用到 D27。要继续卖，请先延长到期时间。");
  assert.deepEqual(endingNotice(offer("account", 17 * DAY), 17 * DAY, zh, day),
    { tone: "warn", text: "账号套餐显示 D17 已到期。已经续费的话，在 Client 刷新账号额度。" });
  assert.match(endingNotice(offer("account", 17 * DAY, 1), 0, en, day)!.text, /ends on D17, and 1 paying buyer is covered until D27\. If it doesn’t renew/);
  assert.match(endingNotice(offer("share", 5 * DAY), 0, en, day)!.text, /3 paying buyers are covered until D27\. Extend it first/);
  assert.match(endingNotice(offer("account", 17 * DAY), 18 * DAY, en, day)!.text, /shows as ended on D17.*refresh the account quota/);
  for (const w of [zh, en]) {
    // The outage notice already covers a Share that has ended.
    assert.equal(endingNotice(offer("share", 5 * DAY), 5 * DAY, w, day), undefined);
    assert.equal(endingNotice(offer("account", 17 * DAY, 0), 0, w, day), undefined);
    assert.equal(endingNotice(offer("account", 17 * DAY), 20 * DAY + 1, w, day), undefined);
    assert.equal(endingNotice({ ending: null }, 0, w, day), undefined);
    assert.equal(endingNotice({}, 0, w, day), undefined);
  }
});

test("the listing form mentions an end within the next 30 days only", () => {
  const day = (ms: number) => `D${ms / DAY}`;
  const account = { kind: "account", atMs: 30 * DAY } as const;
  assert.equal(endingHint(account, 0, zh, day), "账号套餐 D30 到期。没续上的话，之后停用的时间会退给买家。");
  assert.equal(endingHint({ kind: "share", atMs: 5 * DAY }, 0, zh, day), "这个 Share D5 到期，之后停用的时间会退给买家。");
  assert.match(endingHint(account, 0, en, day)!, /ends on D30\. If it isn’t renewed, buyers are refunded/);
  assert.match(endingHint({ kind: "share", atMs: 5 * DAY }, 0, en, day)!, /This Share ends on D5/);
  assert.equal(endingHint(account, -1, zh, day), undefined);
  assert.equal(endingHint(account, 30 * DAY, zh, day), undefined);
  for (const w of [zh, en]) {
    assert.equal(endingHint(null, 0, w, day), undefined);
    assert.equal(endingHint(undefined, 0, w, day), undefined);
  }
});

test("buyers see platform downtime and sellers and site owners see the restart", () => {
  for (const w of [zh, en]) {
    const platform = w("平台停机或重启", "The platform was down or restarting");
    const restart = w("Router 重启，Client 还没连上", "The Router restarted and the Client was reconnecting");
    assert.equal(buyerCause("platform", w), platform);
    const card = subscriptionOutage({ ...active, outageReason: "platform" }, w)!;
    assert.ok(card.detail.startsWith(platform));
    assert.doesNotMatch(card.title + card.detail, /卖家|车主|账号|seller|account|Client|Router/);
    assert.equal(outageReason("router_restart", w), restart);
    assert.equal(outageReason("router_gap", w), w("Router 停机", "The Router was down"));
    const offer = { outage: true, outageSinceMs: 0, outageReason: "router_restart", buyers: 1 } as Offer;
    assert.ok(sellingOutage(offer, HOUR, w, String)!.title.startsWith(restart));
  }
});

test("site entry failures reassure sellers and keep buyer messages about the platform", () => {
  const reason = "router_entry";
  const offer = { outage: true, outageSinceMs: 0, outageReason: reason, buyers: 1 } as Offer;
  for (const w of [zh, en]) {
    const label = w("网站入口连不上，你的 Client 正常", "The site could not be reached. Your Client was fine");
    const seller = sellingOutage(offer, HOUR, w, String)!;
    assert.ok(seller.title.startsWith(label));
    assert.equal(seller.fix, w("无需操作。", "No action is needed."));
    assert.equal(outageReason(reason, w), label);
    const order = new ApiError(409, "", "DAILY_SHARE_UNAVAILABLE", { reason });
    assert.equal(explain(order, w), w("网站入口暂时连不上，请稍后再试", "The site is temporarily unreachable. Please try again later."));
    const card = subscriptionOutage({ ...active, outageReason: "platform" }, w)!;
    assert.ok(card.detail.startsWith(w("平台停机或重启。停服期间", "The platform was down or restarting. Downtime")));
  }
});

test("short observations use whole hours for the label and the actual duration for downtime", () => {
  for (const w of [zh, en]) {
    assert.equal(uptimeText(800, 6 * HOUR - 1, w), w("80.0% · 观察 5 小时", "80.0% over 5 h"));
    assert.equal(uptimeText(800, DAY, w), "80.0%");
    assert.equal(uptimeText(800, undefined, w), "80.0%");
    assert.equal(uptimeText(null, HOUR - 1, w), w("刚上架", "New"));
    const show = (ms?: number) => weekUptime(800, false, () => "", w, ms);
    assert.ok(show(5 * HOUR).startsWith(w("只观察了 5 小时。累计约 1 小时用不了。", "Only watched for 5 h. Down for about 1 h in all.")));
    assert.ok(show(2.5 * HOUR).startsWith(w("只观察了 2 小时。累计约 30 分钟用不了。", "Only watched for 2 h. Down for about 30 min in all.")));
    assert.ok(show(DAY).startsWith(w("累计约 5 小时用不了。", "Down for about 5 h in all.")));
    assert.ok(show().startsWith(w("累计约 34 小时用不了。", "Down for about 34 h in all.")));
    assert.equal(weekUptime(null, true, () => "", w, HOUR - 1), w("刚上架，还没有记录。", "Just listed. No records yet."));
  }
});

test("switch choices name the uptime before the short observation in both languages", () => {
  for (const w of [zh, en]) {
    const rate = w("近 7 天可用 82.5%", "82.5% uptime");
    assert.equal(uptimeText(825, 9 * HOUR, w, "switch"), w("近 7 天可用 82.5% · 观察 9 小时", "82.5% uptime over 9 h"));
    assert.equal(uptimeText(825, DAY, w, "switch"), rate);
    assert.equal(uptimeText(825, undefined, w, "switch"), rate);
    assert.equal(uptimeText(null, HOUR - 1, w, "switch"), w("刚上架", "New"));
  }
});

test("seven-day uptime excludes platform downtime only when there is a record", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const w = locale === "zh-CN" ? zh : en;
    const show = (uptime: number | null, whole = false) =>
      weekUptime(uptime, whole, (key) => messages[locale][key], w);
    const suffix = w("。不含平台停机。", ". Platform downtime is not included.");
    assert.ok(show(1000).endsWith(suffix));
    assert.ok(show(900).endsWith(suffix));
    assert.ok(show(900, true).endsWith(suffix));
    assert.equal(show(null), w("刚上架，还没有记录。", "Just listed. No records yet."));
  }
});

test("unsold listing cards explain the purchase block and the sign-in or API key fix in both languages", () => {
  const offer = { outage: true, buyers: 1, affectedBuyers: 0, outageReason: "authentication_failed", outageSinceMs: 0 } as Offer;
  assert.deepEqual(sellingOutage(offer, HOUR, zh, String), {
    title: "上游拒绝了这个账号 · 已停 1 小时 · 现在没人能买",
    fix: "登录或密钥可能已失效。在 Client 里重新登录或更换密钥，之后自动恢复。",
  });
  const card = sellingOutage(offer, HOUR, en, String)!;
  assert.equal(card.title, "Upstream sign-in failed · Down for 1 h · No one can buy it right now");
  assert.match(card.fix, /Sign in again or replace the API key/);
});

test("seller outage bell copy matches email for zero, multiple and mixed buyers in both languages", () => {
  const eventKind = "share_daily_down";
  for (const { payload, zh: cn, en: english } of sellerOutages) {
    for (const [w, locale, [title, detail]] of [[zh, "zh-CN", cn], [en, "en", english]] as const) {
      if (!payload.items) {
        assert.deepEqual(outageMessage(eventKind, payload, w), { title, detail });
      } else {
        // The bell reads the Router's localized summary for grouped notices.
        const notice = { id: "1", category: "service" as const, eventKind, objectKind: "share_daily",
          objectId: "first", createdAt: "2026-12-29T00:00:00Z", readAt: null,
          payload: { ...payload, titleZh: cn[0], title: english[0], summaryZh: cn[1], summaryEn: english[1] } };
        assert.deepEqual(localizedNotice(notice, locale), { title, summary: detail });
      }
    }
  }
});

test("only the seller sees the remedy and each UTC day settles separately", () => {
  const p = { share: "studio-pro", reason: "authentication_failed", role: "provider", affectedBuyers: 4 };
  assert.match(outageMessage("share_daily_down", p, zh)!.title, /studio-pro 停服：上游拒绝/);
  assert.match(outageMessage("share_daily_down", p, en)!.detail, /4.*Sign in again/);
  const buyer = { ...p, role: "buyer", downMs: 26 * HOUR };
  assert.doesNotMatch(outageMessage("share_daily_down", buyer, zh)!.detail, /登录|authentication_failed/);
  assert.match(outageMessage("share_daily_back", buyer, en)!.detail, /26 h.*each UTC day/);
  assert.match(outageMessage("share_daily_back", buyer, zh)!.detail, /26 小时.*逐日/);
});

test("seller disconnect notices distinguish quota-only and outage consent", () => {
  const p = { share: "studio", reason: "offline", role: "buyer", overflowLimitUsd: 3 };
  assert.match(outageMessage("share_daily_down", p, zh)!.detail, /已自动按量继续，今天最多 \$3，恢复后自动用回包月/);
  assert.match(outageMessage("share_daily_down", p, en)!.detail, /\$3 limit today/);
  p.overflowLimitUsd = 0;
  assert.match(outageMessage("share_daily_down", p, zh)!.detail, /打开按量继续，断线时程序不停/);
  assert.match(outageMessage("share_daily_down", p, en)!.detail, /Turn on pay-as-you-go/);
  assert.doesNotMatch(outageMessage("share_daily_back", p, zh)!.detail, /按量继续/);
});

test("a paused fallback stops for both an outage and an exhausted quota and keeps the refund detail", () => {
  const overflow = { revision: 1, limitUsd: 5, spentUnits: "8640000", outage: true, account: true };
  const s = { ...active, models: ["m"], overflow };
  const at = () => "15:00";
  for (const locale of ["zh-CN", "en"] as const) {
    const w = locale === "zh-CN" ? zh : en;
    const t: Parameters<typeof continuationMessage>[2] = (key, values) => interpolate(messages[locale][key], values);
    for (const paused of ["market_closed", "buyer_paused"] as const) {
      const down = subscriptionState(s, HOUR, "normal", w, t, at, ["m"], paused);
      assert.equal(down.fallback, paused);
      assert.equal(down.continuing, false);
      assert.equal(down.state.tone, "danger");
      const notice = continuationMessage(s, paused, t, w, at);
      assert.ok(notice.title.includes(t(`shareMarket.overflow.halt.${paused}`)));
      assert.match(notice.title, /请求会失败|Requests will fail/);
      const why = t(`shareMarket.overflow.why.${paused}`);
      assert.equal(notice.detail, why);
      const account = { ...s, outageResetMs: 1, overflow: { ...overflow, accountLimited: true } };
      const before = continuationMessage(account, "running", t, w, at).detail;
      assert.equal(continuationMessage(account, paused, t, w, at).detail, before + w("", " ") + why);
      const used = subscriptionState({ ...s, outage: false }, HOUR, "exhausted", w, t, at, [], paused);
      assert.equal(used.continuing, false);
      assert.deepEqual(used.state, { tone: "danger", text: t(`shareMarket.overflow.halt.${paused}`) });
    }
    assert.equal(subscriptionState(s, HOUR, "normal", w, t, at).continuing, true);
  }
});

test("account limit cards and notices show the recovery, refund and actual consent in both languages", () => {
  const s = { ...active, outageResetMs: 8, overflow: { accountLimited: true, revision: 1, limitUsd: 3, spentUnits: "8640000" } };
  for (const locale of ["zh-CN", "en"] as const) {
    const cn = locale === "zh-CN";
    const w = cn ? zh : en;
    const at = (ms: number) => `${ms}:00 UTC`;
    const t: Parameters<typeof continuationMessage>[2] = (key, values) => interpolate(messages[locale][key], values);
    for (const [state, expected] of [
      ["running", cn ? /正在按量继续.*\$1.*\$3/ : /Paying as you go.*\$1.*\$3/],
      ["off", cn ? /请求会失败/ : /Requests will fail/],
      ["limit", cn ? /按量已达上限/ : /spending limit reached/],
      ["balance", cn ? /余额不足/ : /Balance too low/],
      ["unsold", cn ? /暂无货源/ : /No supplier/],
    ] as const) {
      const card = continuationMessage(s, state, t, w, at);
      assert.match(card.title, cn ? /卖家账号的官方限额用完/ : /official limit/);
      assert.match(card.title, expected);
      assert.match(card.detail, cn ? /预计 8:00 UTC 恢复。停用期间按时长退款/ : /resume at 8:00 UTC.*refunded/);
      const unknown = continuationMessage({ ...s, outageResetMs: null }, state, t, w, at);
      assert.doesNotMatch(unknown.detail, /预计|resume|UTC/);
    }
    for (const overflowLimitUsd of [3, 0]) {
      const p = { role: "buyer", share: "studio", reason: "quota", overflowLimitUsd, outageResetMs: 8 };
      const notice = outageMessage("share_daily_down", p, w, at)!;
      assert.match(notice.title, cn ? /studio 卖家账号的限额用完/ : /studio.*official limit/);
      assert.match(notice.detail, /8:00 UTC/);
      assert.doesNotMatch(notice.detail, /离线|断线|offline|reconnect/);
      assert.match(notice.detail, overflowLimitUsd ? /\$3/ : cn ? /打开按量继续，程序不停/ : /Turn on pay-as-you-go/);
      assert.doesNotMatch(outageMessage("share_daily_down", { ...p, outageResetMs: null }, w, at)!.detail, /预计|resume at|8:00/);
    }
  }
});

test("what is down comes first and the rest keeps its order", () => {
  const list = [1, 2, 3, 4].map((id) => ({ id, outage: id > 2 }));
  assert.deepEqual(downFirst(list).map((item) => item.id), [3, 4, 1, 2]);
});

test("subscription changes name both sides in each language", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const text = changeText([
      { kind: "model", before: "claude-opus-5-6", after: "claude-haiku-4-5" },
      { kind: "plan", before: "Claude Max 20x", after: "Claude Pro" },
      { kind: "provider", before: "anthropic", after: "openai" },
      { kind: "removed", before: "gpt-5", after: "" },
      { kind: "model", before: "", after: "gpt-5-mini" },
      { kind: "provider", before: "official", after: "relay" },
    ], (key, values) => interpolate(messages[locale][key], values), locale);
    assert.match(text, locale === "zh-CN" ? /卖家把 Claude Opus 5.6 换成了 Claude Haiku 4.5。/ : /replaced Claude Opus 5.6 with Claude Haiku 4.5/);
    assert.match(text, /Claude Max 20x.*Claude Pro.*Anthropic.*OpenAI.*GPT-5.*GPT-5 Mini/);
    assert.match(text, locale === "zh-CN" ? /第三方中转/ : /third-party relay/);
    assert.ok(!text.includes("{"));
  }
});

test("idle listing facts and single-field edits in both languages", () => {
  const price = { kind: "price", cheapestRateMilli: 40, monthlyGainUnits: "1399680000", renewalLossUnits: "139968000", renewingBuyers: 2, worth: true } as const;
  for (const locale of ["zh-CN", "en"] as const) {
    const cn = locale === "zh-CN";
    const show = (reasons: ListingReason[], everSold = false, whole = false) =>
      listingAdvice({ idleDays: 5, everSold, rank: 3, peers: 3, reasons }, whole,
        (key, values) => interpolate(messages[locale][key], values), cn ? zh : en);
    const down = show([{ kind: "unsteady", uptimeMilli: 766 }]);
    assert.equal(down.title, cn ? "挂了 5 天，还没有人买" : "Listed for 5 days with no buyers yet");
    assert.match(down.rows[0].text, cn ? /76.6%.*排在所有稳定.*先解决断线/ : /76.6%.*after all stable.*Fix/);
    assert.equal(down.rows[0].prefill, undefined);
    const { title, rows } = show([price, { kind: "minimum", minDailyUsd: 30, medianDailyUsd: 15 }, { kind: "noTrial" }], true);
    assert.equal(title, cn ? "5 天没有新买家" : "No new buyers for 5 days");
    assert.match(rows[0].text, cn ? /4 个.*第 3.*0.4 折.*\$162.00.*2 个买家.*\$16.20/ : /3 of 4.*96% off.*\$162.00.*\$16.20.*2 existing/);
    assert.match(rows[1].text, cn ? /\$30\/天.*\$15\/天/ : /\$30\/day.*\$15\/day/);
    assert.match(rows[2].text, cn ? /一半.*免费试用/ : /half.*free trial/);
    assert.deepEqual(rows.map(r => r.prefill), [{ rateMilli: 40 }, { minDailyUsd: 15 }, { trialEnabled: true }]);
    assert.deepEqual(rows.map(r => r.action), cn ? ["改价", "改最低购买", "开启试用"] : ["Change price", "Change minimum", "Enable trial"]);
    const bad = show([{ ...price, monthlyGainUnits: "8640000", worth: false }]).rows[0];
    assert.match(bad.text, cn ? /不划算/ : /wouldn’t pay off/);
    assert.equal(bad.action, undefined);
    assert.equal(bad.prefill, undefined);
    const rent = show([{ ...price, renewingBuyers: 0 }], false, true).rows[0];
    assert.match(rent.text, cn ? /\$12.00\/30 天/ : /\$12.00 for 30 days/);
    assert.doesNotMatch(rent.text, /折|% off|\$16.20/);
    assert.deepEqual(rent.prefill, { rateMilli: 40 });
    const usage = { kind: "usage", rateMilli: 22, actualRateMilli: 53 } as const;
    assert.match(show([usage]).rows[0].text, cn ? /用量偏高.*实际价格排序，约相当于 0.53 折/ : /runs high.*actual price.*94.7% off/);
    assert.match(show([usage], false, true).rows[0].text, cn ? /\$15.90\/30 天/ : /\$15.90 for 30 days/);
    assert.equal(show([usage]).rows[0].action, undefined);
    assert.deepEqual(show([]).rows, []);
    assert.match(show([]).empty, cn ? /没有明显问题/ : /No obvious issues/);
    const alone = listingAdvice({ idleDays: 5, everSold: false, rank: 1, peers: 0, reasons: [] }, false,
      (key, values) => interpolate(messages[locale][key], values), cn ? zh : en);
    assert.match(alone.empty, cn ? /没有能比较的同类/ : /No similar listings/);
  }
});

test("daily concurrency and queue notices show the same counts in both languages", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const cn = locale === "zh-CN";
    const m = messages[locale];
    assert.match(interpolate(m["shareMarket.queue.atOnce"], { max: 7, min: 3 }), cn ? /最多 7.*至少 3/ : /Up to 7.*at least 3/);
    assert.match(interpolate(m["shareMarket.queue.waited"], { queued: 3, seconds: 8 }), cn ? /3 次.*8 秒/ : /3.*8 s/);
    assert.match(interpolate(m["shareMarket.queue.missed"], { missed: 1 }), cn ? /没轮到.*1 次/ : /1 couldn’t start/);
    assert.match(interpolate(m["shareMarket.queue.seller"], { missed: 4, sold: 37, total: 12 }),
      cn ? /4 次.*37.*12.*调高/ : /4 requests.*37.*12.*raising/);
  }
});

test("daily offers and groups show the buyer's next step in both languages", () => {
  for (const locale of ["zh-CN", "en"] as const) {
    const cn = locale === "zh-CN";
    const t: Parameters<typeof accessMessage>[1] = (key) => messages[locale][key];
    assert.deepEqual(accessMessage({ status: "apply" }, t), {
      text: cn ? "需要车主先批准" : "The seller approves buyers first",
      button: cn ? "申请购买" : "Ask to buy", variant: "outline",
    });
    assert.deepEqual(accessMessage({ status: "requested", id: "r1", revision: 1 }, t), {
      text: cn ? "已申请，等车主批准" : "Request sent. Waiting for the seller’s approval",
      button: cn ? "撤回申请" : "Withdraw request", variant: "ghost",
    });
    assert.deepEqual(accessMessage({ status: "denied" }, t), {
      text: cn ? "车主没有对你开放" : "The seller has not opened it to you", button: null,
    });
    assert.equal(t("marketAccess.product.clientHost"), cn ? "Client 市场" : "Client Market");
    for (const key of ["approvalRequired", "dailyOffer", "dailyPool", "oldSeats", "requestSent", "scopeHelp", "stopRenewing", "tokenHelp"] as const) {
      const text = t(`marketAccess.${key}`);
      assert.ok(text.trim());
      assert.doesNotMatch(text, /Provider|Owner|反代|。 /);
    }
  }
});

test("unavailable account cards and notifications show the action but no private cause or reset", () => {
  const s: Subscription = { ...active, outageReason: "account", outageResetMs: 8,
    overflow: { accountUnavailable: true, revision: 1, limitUsd: 5, spentUnits: "8640000" } };
  for (const locale of ["zh-CN", "en"] as const) {
    const cn = locale === "zh-CN";
    const w = cn ? zh : en;
    const t: Parameters<typeof continuationMessage>[2] = (key, values) => interpolate(messages[locale][key], values);
    const title = cn ? /卖家的账号暂时不可用/ : /seller's account.*temporarily unavailable/;
    assert.equal(t("shareMarket.overflow.account"), cn ? "卖家的账号用不了时也继续（限额用完、登录失效）"
      : "Also continue when the seller's account can't be used (limit reached or signed out)");
    for (const [state, expected] of [
      ["running", cn ? /正在按量继续.*\$1.*\$5/ : /Paying as you go.*\$1.*\$5/],
      ["balance", cn ? /余额不足/ : /Balance too low/],
      ["limit", cn ? /按量已达上限/ : /spending limit reached/],
      ["unsold", cn ? /暂无货源/ : /No supplier/],
      ["off", cn ? /请求会失败/ : /Requests will fail/],
    ] as const) {
      const card = continuationMessage(s, state, t, w, () => "reset time");
      assert.match(card.title, title);
      assert.match(card.title, expected);
      assert.match(card.detail, cn ? /停用期间按时长退款/ : /refunded for downtime/);
      assert.doesNotMatch(card.title + card.detail, /登录|预计|重置|reset time|signed out|offline|official limit/);
    }
    for (const overflowLimitUsd of [0, 5]) {
      const p = { role: "buyer", reason: "account", share: "studio", overflowLimitUsd };
      const notice = outageMessage("share_daily_down", p, w)!;
      assert.match(notice.title, title);
      assert.match(notice.detail, overflowLimitUsd ? /\$5/ : cn ? /打开按量继续，程序不停/ : /Turn on pay-as-you-go/);
      assert.doesNotMatch(notice.detail, /登录|预计|重置|signed out|offline|reset/);
    }
    const other = outageMessage("share_daily_down", { role: "buyer", reason: "account" }, w)!;
    assert.doesNotMatch(other.detail, /已自动按量继续|打开按量继续|started automatically|Turn on pay-as-you-go/);
  }
});

test("the bell has one outage explanation for each role, direction and grouping, even on old notices", () => {
  for (const w of [zh, en]) {
    for (const role of ["buyer", "provider"]) {
      for (const kind of ["share_daily_down", "share_daily_back"]) {
        const single = { role, share: "Ocean", affectedBuyers: 3, downMs: HOUR,
          reason: role === "buyer" ? "quota" : "quota_blocked", outageResetMs: 123, overflowLimitUsd: 3 };
        const at = () => "23:24";
        const local = outageMessage(kind, single, w, at)!;
        const snapshot = { title: "Router", summary: local.detail };
        for (const copy of [snapshot, { title: "Old", summary: null }, null]) {
          const one = outageMessage(kind, single, w, at, copy)!;
          assert.deepEqual(one, local);
          assert.ok(one.detail.length > 0);
          assert.equal(one.detail.split(local.detail).length, 2);
          if (kind === "share_daily_down") assert.equal(one.detail.split("23:24").length, 2);
        }
        const items = [single, { ...single, share: "Birch" }];
        const group = { role, items };
        const summary = "Ocean, Birch. " + local.detail;
        const grouped = outageMessage(kind, group, w, at, { title: "Two", summary })!;
        assert.deepEqual(grouped, { title: "Two", detail: summary });
        const legacy = outageMessage(kind, group, w, at, { title: "Two", summary: null })!;
        assert.ok(legacy.detail.includes("Ocean") && legacy.detail.includes("Birch"));
        assert.equal(legacy.detail.split(local.detail).length, 2);
      }
    }
  }
});

test("a buyer sees the account outage remedy once", () => {
  const payload = { share: "Ocean", role: "buyer", reason: "account", overflowLimitUsd: 0 };
  const detail = "你的 Key 和设置没问题。打开按量继续，程序不停。停用期间按时长自动退款，当天结束后结算。";
  const notice = outageMessage("share_daily_down", payload, zh, String, { title: "Ocean", summary: detail });
  assert.deepEqual(notice, { title: "Ocean：卖家的账号暂时不可用", detail });
});

test("the 409 uses the catalog pause notice in either language", () => {
  const error = new ApiError(409, "changed", "MARKET_RENTALS_PAUSED");
  assert.equal(explain(error, zh), "站长暂停了新租用，恢复后可以购买。已有租约照常。");
  assert.equal(explain(error, en), "The site owner has paused new rentals. You can buy once they resume. Running rentals continue.");
  assert.equal(explain(error, zh), messages["zh-CN"]["market.rentalsPaused"]);
  assert.equal(explain(error, en), messages.en["market.rentalsPaused"]);
});

test("reported answers give each party the count, the source and the two models", () => {
  const change = { kind: "answered", before: "gpt-6.3-astra", after: "gpt-5.4-mini", count: 5 } as const;
  for (const locale of ["zh-CN", "en"] as const) {
    const show = (seller: boolean) => changeText([change], (key, values) => interpolate(messages[locale][key], values), locale, seller);
    assert.match(show(true), locale === "zh-CN"
      ? /上游报告实际回答的是.*GPT-5.4 Mini，你卖的是 GPT-6.3 Astra，近 7 天 5 次/
      : /upstream reported GPT-5.4 Mini for 5 requests in the last 7 days.*listed GPT-6.3 Astra/);
    assert.match(show(false), locale === "zh-CN"
      ? /上游报告：近 7 天有 5 次请求由 GPT-5.4 Mini 回答，不是你买的 GPT-6.3 Astra/
      : /upstream says GPT-5.4 Mini answered 5 of your requests.*7 days.*bought GPT-6.3 Astra/);
    assert.match(messages[locale]["shareMarket.change.reportNote"], locale === "zh-CN" ? /不代表本站验证过模型/ : /does not mean the site verified/);
  }
});

test("offline listings use the Client deadline even if the Share went down earlier", () => {
  const offer = { outage: true, outageReason: "share_offline", outageSinceMs: 0, restoreByMs: 9 * DAY } as Offer;
  const at = (ms: number) => `D${ms / DAY}`;
  assert.equal(sellingOutage(offer, 3 * DAY, zh, at)?.title, "离线中，D9 前恢复就保留挂售和买家");
  assert.match(sellingOutage(offer, 3 * DAY, en, at)!.title, /Reconnect before D9.*listing and subscribers/);
  const closed = { ...offer, restoreByMs: undefined, closeReason: "client_gone" };
  assert.match(sellingOutage(closed, 10 * DAY, zh, at)!.title, /连续 7 天.*已下架/);
  assert.match(sellingOutage(closed, 10 * DAY, en, at)!.title, /7 consecutive days.*removed/);
  assert.match(endReason("client_gone", zh), /卖家的 Client 连续 7 天.*订阅已结束.*已退回/);
  assert.match(endReason("client_gone", en), /7 consecutive days.*subscription ended.*refunded/);
  assert.match(endReason("client_gone", zh, true), /试用已结束，没有扣款/);
});

test("departure reasons speak to the seller in both languages", () => {
  for (const [reason, cn, english] of [
    ["cancelled", "买家关了续订", "Buyer turned off renewal"],
    ["seller_declined", "你选了到期不续", "You declined renewal"],
    ["offer_closed", "挂售已下架", "Listing closed"],
    ["share_deleted", "挂售已下架", "Listing closed"],
    ["client_gone", "Client 连续 7 天没有上线，挂售已下架", "Your Client was offline for 7 consecutive days. The listing was removed."],
    ["content_not_confirmed", "没确认服务变更", "Service changes not confirmed"],
    ["price_not_confirmed", "没确认新价格", "New price not confirmed"],
    ["balance", "余额不够续订", "Insufficient balance to renew"],
    ["unavailable", "续订时 Share 一直不可用", "Share stayed unavailable during renewal"],
    ["client_retired", "原设备已停止提供这个 Share", "Original device stopped serving this Share"],
    ["client_subdomain_takeover", "原设备已停止提供这个 Share", "Original device stopped serving this Share"],
    ["owner_changed", "Share 已更换卖家", "Share changed sellers"],
    ["trial_over", "试用到期", "Trial expired"],
    ["trial_spent", "试用额度已用完", "Trial quota used up"],
    ["trial_failed", "试用没开通", "Trial did not start"],
    ["purchased", "已转为付费订阅", "Converted to a paid subscription"],
    ["start_cancelled", "买家取消了等待", "Buyer cancelled before activation"],
    ["start_unavailable", "开通时 Share 一直不可用", "Share stayed unavailable at activation"],
    ["client_silent", "你的 Client 没有响应", "Your Client did not respond"],
    ["client_refused", "你的 Client 没有接受", "Your Client declined the order"],
    ["period_over", "本期已结束", "Period ended"],
    ["plan_changed", "续订方案变了", "Renewal plan changed"],
    ["exit", "提前退出", "Left early"],
    ["unknown", "已结束", "Ended"],
    [null, "已结束", "Ended"],
  ] as const) {
    assert.equal(departedReason({ reason }, zh), cn);
    assert.equal(departedReason({ reason }, en), english);
  }
  for (const [facts, cn, english] of [
    [{ cause: "private_use" }, "租期内你自己也在用", "you also used the Share during the rental"],
    [{ cause: "downgraded" }, "套餐变了", "plan changed"],
    [{ cause: "plan" }, "套餐变了", "plan changed"],
    [{ cause: "provider" }, "供应商变了", "provider changed"],
    [{ cause: "model" }, "固定模型变了", "fixed model changed"],
    [{ cause: "removed" }, "用过的模型不能选了", "a previously used model became unavailable"],
    [{ cause: "answered" }, "上游报告的回答模型与挂售不符", "upstream reported a different model from the one listed"],
    [{ cause: "outage", window: "week", downMs: 50 * HOUR }, "7 天内共中断 50 小时", "down for 50 h in 7 days"],
    [{ cause: "outage", window: "continuous", downMs: 48 * HOUR }, "连续中断 48 小时", "down for 48 h in a row"],
    [{ cause: "outage", window: "continuous", downMs: 49 * HOUR, platform: true }, "平台停机 49 小时", "platform down for 49 h"],
    [{ cause: "outage", window: "week", downMs: 50 * HOUR, platformMs: HOUR }, "7 天内共中断 50 小时，其中平台停机 1 小时", "down for 50 h in 7 days, including 1 h of platform downtime"],
  ] as const) {
    assert.equal(departedReason({ reason: "exit", ...facts }, zh), "提前退出：" + cn);
    assert.equal(departedReason({ reason: "exit", ...facts }, en), "Left early · " + english);
  }
  assert.equal(departedReason({ reason: "exit", cause: "future" }, zh), "已结束");
  assert.equal(departedReason({ reason: "exit", cause: "future" }, en), "Ended");
});
