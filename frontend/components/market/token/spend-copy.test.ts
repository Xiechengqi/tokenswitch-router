import assert from "node:assert/strict";
import test from "node:test";
import { trialText, priceNote, stateText, keyExhaustedText, lowRunwayText, spendBlocksRequests, spendShowsBalanceWarning } from "./spend-copy";
import { suggestedTokenTopupUnits } from "@/lib/market-wallet-money";
import type { Spend } from "./common";

const zh = (a: string) => a;
const en = (_a: string, b: string) => b;
const spend = (patch: Partial<Spend>): Spend => ({ level: "low", availableUnits: "18144000", perDayUnits: "8640000", hoursLeft: 5, ...patch });

test("price state and the server's recent exceptions are shown in either locale", () => {
  const blocked = { state: "price_blocked", maxCoefficientPpm: 100000, lowestCoefficientPpm: 500000 } as const;
  assert.equal(stateText(zh, blocked.state), "价格超过上限");
  assert.equal(priceNote(zh, blocked), "最高 1 折，现在最低 5 折");
  assert.match(priceNote(en, blocked), /90% off.*50% off/);
  const partial = { ...blocked, state: "active", blockedModels: [{model: "Astra", lowestCoefficientPpm: 500000}], moreBlockedModels: 3 } as const;
  const row = { ...partial, blockedModels: [...partial.blockedModels] };
  assert.equal(stateText(en, row.state), "Active");
  assert.match(priceNote(zh, row), /5 折.*另有 3 个/);
  assert.match(priceNote(en, row), /50% off.*3 more/);
  assert.equal(priceNote(en, { ...row, state: "price_blocked" }), priceNote(en, row));
  assert.equal(priceNote(en, { ...row, state: "paused" }), "");
});

test("a low balance warns but does not block trial requests", () => {
  assert.equal(spendBlocksRequests(spend({ level: "low" })), false);
  assert.equal(spendShowsBalanceWarning(spend({ level: "low" })), true);
  assert.equal(spendBlocksRequests(spend({ level: "busy" })), true);
  assert.equal(spendBlocksRequests(spend({ level: "out" })), true);
  assert.equal(spendShowsBalanceWarning(spend({ level: "ok" })), false);
});

test("token spend runway uses whole hours and a special under-one-hour wording", () => {
  assert.equal(lowRunwayText(zh, spend({})).duration, "约能用 5 小时");
  assert.equal(lowRunwayText(zh, spend({ hoursLeft: 0 })).duration, "撑不到 1 小时");
  assert.equal(lowRunwayText(en, spend({ hoursLeft: null })).duration, "less than 1 hour");
});

test("suggested topup covers seven peak days in bounded whole dollars", () => {
  const amount = (availableUnits: string, perDayUnits = "8640000") => suggestedTokenTopupUnits(availableUnits, perDayUnits);
  assert.equal(amount("18144000"), "43200000");
  assert.equal(amount("60480001"), "8640000");
  assert.equal(amount("60480000"), "8640000");
  assert.equal(amount("0", "2000000000"), "8640000000");
});

test("exhausted key copy explains refusal and recovery bilingually", () => {
  assert.equal(
    keyExhaustedText(en, 100n),
    "Less than $0.10 left. New requests are refused. Raise the limit to resume.",
  );
  assert.equal(keyExhaustedText(zh, 100n), "剩余不足 $0.10，新请求被拒绝，提高额度后恢复");
  assert.doesNotMatch(keyExhaustedText(en, 864000n), /Less than/);
  assert.equal(keyExhaustedText(zh, 0n, "5 天"), "新请求被拒绝，5 天后恢复；提高额度可马上恢复");
  assert.equal(
    keyExhaustedText(en, 0n, "5 days"),
    "New requests are refused until it resets in 5 days. Raise the limit to resume now.",
  );
});

test("only an available trial clears the balance block and shows a neutral amount", () => {
  const trial = { remainingUnits: "604800", expiresMs: Date.UTC(2027, 0, 7), used: false };
  const active = spend({ level: "out", trial });
  assert.equal(spendBlocksRequests(active), false);
  assert.equal(spendShowsBalanceWarning(active), false);
  assert.equal(trialText(zh, trial), "免费试用还剩 $0.07，到1月7日");
  assert.match(trialText(en, trial), /\$0.07.*Jan 7/);
  assert.equal(spendBlocksRequests({ ...active, level: "busy" }), true);
  const used = { ...trial, remainingUnits: "0", used: true };
  assert.equal(spendBlocksRequests({ ...active, trial: used }), true);
  assert.match(trialText(zh, used), /已用完/);
  assert.equal(trialText(zh, { ...trial, expiresMs: null }).includes("7天"), true);
});
