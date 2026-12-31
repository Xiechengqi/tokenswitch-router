import { interpolate, messages } from "@/lib/i18n-all";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { AppLocale, MessageKey, MessageValues } from "@/lib/i18n";
import type { SellerRentalRecord } from "@/lib/online-client-market";
import { rentalOwnEnd } from "./price-changes";
import { reclaimComingText, reclaimCostText, reclaimEffectText, reclaimText, recordRows } from "./seller-record";

const fresh: SellerRentalRecord = {
  everRented: false, rentals: 0, active: 0, reclaimed: 0, violationClaimed: 0,
  longestDays: null, medianDays: null, medianReclaimHours: null, frequentReclaims: false,
};
const idle = { ...fresh, everRented: true };
const calm = { ...idle, rentals: 5, active: 1 };
const frequent = { ...calm, reclaimed: 3, violationClaimed: 1, longestDays: 40, medianDays: 12, medianReclaimHours: 20, frequentReclaims: true };
const words = (locale: AppLocale) => (key: MessageKey, values?: MessageValues) => interpolate(messages[locale][key], values);
const zh = words("zh-CN");
const en = words("en");
const source = (name: string) => readFileSync(new URL(name, import.meta.url), "utf8");

test("the card tells never rented, not lately, no reclaims and reclaims apart", () => {
  assert.deepEqual([fresh, idle, calm, frequent].map((record) => reclaimText(record, zh)),
    ["还没出租过", "近 90 天没有出租", "近 90 天 0 次 / 共 5 次", "近 90 天 3 次 / 共 5 次"]);
  assert.deepEqual([fresh, idle, calm, frequent].map((record) => reclaimText(record, en)),
    ["Never rented", "No rentals in 90 days", "0 of 5 in 90 days", "3 of 5 in 90 days"]);
});

test("an older Router without the record hides the row, and only frequent reclaims turn it amber", () => {
  const shop = source("./online-shop.tsx");
  assert.match(shop, /\{offer && listing\.rentalRecord \? \(/);
  assert.match(shop, /listing\.rentalRecord\.frequentReclaims \? "text-amber-800" : "text-foreground"/);
  // The offer card shows it; the seller's own card and the drawer's connection facts do not.
  assert.equal(shop.match(/<ClientReliability listing=\{listing\} offer \/>/g)?.length, 1);
  assert.match(source("./client-detail-drawer.tsx"), /<ClientReliability listing=\{listing\} inline \/>/);
  const block = source("./seller-record-block.tsx");
  assert.match(block, /if \(!record\) return null;/);
  assert.match(block, /if \(!record\?\.everRented\) return null;/);
});

test("the drawer lists only what the record can say", () => {
  assert.deepEqual(recordRows(frequent, "zh-CN", zh), [
    ["租出", "5 次"], ["正在出租", "1 台"], ["中途收回", "3 次，其中 1 次称租客违规"],
    ["通常租用", "12天"], ["最长租用", "40天"], ["收回前通常已用", "20小时"],
  ]);
  assert.deepEqual(recordRows(calm, "en", en), [["Rentals", "5"], ["Rented now", "1"], ["Reclaimed early", "0"]]);
  const short = recordRows({ ...frequent, longestDays: 0, medianDays: null, medianReclaimHours: 0 }, "zh-CN", zh);
  assert.deepEqual(short.slice(3), [["最长租用", "不到 1 天"], ["收回前通常已用", "不到 1 小时"]]);
  assert.equal(recordRows({ ...frequent, medianReclaimHours: 100 }, "en", en).at(-1)?.[1], "4 days");
});

test("renting always states the rule and adds the record only after a reclaim", () => {
  const block = source("./seller-record-block.tsx");
  assert.match(block, /if \(!record\?\.reclaimed\) return <p [^>]+>\{rule\}<\/p>;\s*return \(\s*<Alert status="warning">/);
  assert.equal(zh("clientMarket.record.rule"), "卖家可以提前收回：一般提前 24 小时通知，没用完的租金全退，机器上的数据会删除。");
  assert.equal(zh("clientMarket.record.notice", { reclaimed: 3, rentals: 5 }), "这位卖家近 90 天中途收回 3 次（共 5 次）。");
  const checkout = source("./client-checkout.tsx");
  assert.match(checkout, /\{!selfRental && <ReclaimNotice record=\{selected\.rentalRecord\} \/>\}/);
  assert.match(checkout, /selected && !accessDenied && <ReclaimNotice/);
});

test("the reclaim dialog says what each choice does to the record, as the Router will count it", () => {
  const now = 1_800_000_000;
  const day = 86400;
  const month = { reclaimed: 2, ownEnd: now + 20 * day };
  const text = (target: Parameters<typeof reclaimEffectText>[0], mode: Parameters<typeof reclaimEffectText>[1]) => reclaimEffectText(target, mode, now, zh);
  assert.equal(text(month, "period_end"), "不计入中途收回。");
  for (const mode of ["notice", "immediate"] as const) {
    assert.equal(text(month, mode), "会计入你的公开记录：近 90 天中途收回将变成 3 次。");
    assert.equal(text({ ownEnd: month.ownEnd }, mode), "会计入你的公开记录。");
    assert.equal(text({ ...month, ownEnd: null }, mode), "会计入你的公开记录：近 90 天中途收回将变成 3 次。");
    assert.equal(text({ ...month, starting: true }, mode), "");
    // A month that already ran out, paused for payment.
    assert.equal(text({ ...month, ownEnd: now - 1 }, mode), "不计入中途收回。");
  }
  // The rental ends on its own before a 24-hour notice would.
  assert.equal(text({ ...month, ownEnd: now + day }, "notice"), "不计入中途收回。");
  assert.match(text({ ...month, ownEnd: now + day }, "immediate"), /3 次/);
  assert.equal(rentalOwnEnd({ paidThrough: 5, termEndsAt: null, trialSecondsRemaining: null }, now), 5);
  assert.equal(rentalOwnEnd({ termEndsAt: 7 }, now), 7);
  assert.equal(rentalOwnEnd({ trialSecondsRemaining: day }, now), now + day);
  assert.equal(rentalOwnEnd({}, now), null);
  for (const hint of [zh, en].map((t) => t("clientMarket.reclaim.immediateHint"))) assert.match(hint, /24/);
  for (const file of ["./seller-workspace.tsx", "../account-client-section.tsx"]) {
    assert.match(source(file), /ownEnd: rentalOwnEnd\([a-z]+, Math\.floor\(Date\.now\(\) \/ 1000\)\), reclaimed: /);
  }
});

test("the reclaim dialog says what each choice pays the tenant", () => {
  const now = 1_800_000_000;
  const day = 86400;
  const compensation = { rateBps: 1000, capUnits: "86400000", payableUnits: "86400000" };
  const month = { ownEnd: now + 20 * day, compensation };
  const text = (target: Parameters<typeof reclaimCostText>[0], mode: Parameters<typeof reclaimCostText>[1], reason: Parameters<typeof reclaimCostText>[2] = "need_machine", t = zh) =>
    reclaimCostText(target, mode, reason, now, t === zh ? "zh-CN" : "en", t);
  assert.equal(text(month, "notice"), "租客会另外得到约 $10.00，从你这笔租金收入里扣。");
  assert.equal(text(month, "notice", "need_machine", en), "The tenant also gets about $10.00, taken from your income on this rental.");
  assert.equal(text(month, "period_end"), "不用赔。");
  // The month runs out before a 24-hour notice does.
  assert.equal(text({ ...month, ownEnd: now + day }, "notice"), "不用赔。");
  for (const claimed of [text(month, "immediate"), text(month, "notice", "tenant_violation")]) {
    assert.equal(claimed, "不自动赔。租客不认可可以申请，由站长裁定。");
  }
  assert.match(text({ ...month, compensation: { ...compensation, payableUnits: "0" } }, "notice"), /有多少扣多少，不会动你的余额/);
  // An older rental, a trial or an older Router: nothing was agreed, nothing is said.
  for (const compensation of [undefined, null]) assert.equal(text({ ...month, compensation }, "notice"), "");
  for (const file of ["./seller-workspace.tsx", "../account-client-section.tsx"]) assert.match(source(file), /compensation: [a-z]+\.reclaimCompensation/);
});

test("the tenant reads what a coming reclaim pays only when it cuts the paid month short", () => {
  const lease = { reclaimEffectiveAt: 100, reclaimReason: "need_machine" as const, reclaimCompensation: { rateBps: 1000, capUnits: "86400000", payableUnits: "43200000" } };
  const text = (patch: Partial<Parameters<typeof reclaimComingText>[0]>, paidThrough: number | null = 200) => reclaimComingText({ ...lease, ...patch }, paidThrough, "zh-CN", zh);
  assert.equal(text({}), "卖家另外补偿你约 $5.00。");
  assert.match(text({ reclaimReason: "tenant_violation" }), /72 小时内申请/);
  for (const value of [text({}, 100), text({}, null), text({ reclaimEffectiveAt: null }), text({ reclaimCompensation: undefined }), text({ reclaimCompensation: null })]) assert.equal(value, "");
});

test("renting shows both sides the same rate, and only where the Router froze it", () => {
  assert.match(zh("clientMarket.record.sellerPays", { rate: 10 }), /没用完的租金全退，再赔你月租的 10%/);
  assert.match(zh("clientMarket.record.youPay", { rate: 10 }), /赔卖家月租的 10%/);
  assert.match(en("clientMarket.record.sellerPays", { rate: 7.25 }), /plus 7\.25% of the monthly rent/);
  const checkout = source("./client-checkout.tsx");
  assert.match(checkout, /const bothSidesPay = paid && !trialOnly && quote\.terms\.reclaimCompensation === true;/);
  assert.match(checkout, /\{bothSidesPay && <EarlyEndTerms rateBps=\{quote\.terms\.terminationPolicy\.rateBps\} \/>\}/);
  assert.match(checkout, /\{!bothSidesPay && <p>\{t\("clientTermination\.quote"/);
});

test("idle release never promises compensation or a violation", () => {
  assert.equal(reclaimComingText({ reclaimEffectiveAt: 100, reclaimReason: "idle",
    reclaimCompensation: { rateBps: 1000, capUnits: "1000", payableUnits: "10" } }, 200, "zh-CN", zh), "");
  for (const t of [zh, en]) {
    assert.match(t("clientMarket.idle.checkout"), /3.*7.*24/);
    assert.match(t("clientMarket.idle.warning", { days: 2, date: "tomorrow" }), /2.*tomorrow/);
  }
});
