import assert from "node:assert/strict";
import test from "node:test";
import { keyExhaustedText, lowRunwayText, spendBlocksRequests, spendShowsBalanceWarning } from "./spend-copy";
import { suggestedTokenTopupUnits } from "@/lib/market-wallet-money";
import type { Spend } from "./common";

const zh = (a: string) => a;
const en = (_a: string, b: string) => b;
const spend = (patch: Partial<Spend>): Spend => ({ level: "low", availableUnits: "18144000", perDayUnits: "8640000", hoursLeft: 5, ...patch });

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
