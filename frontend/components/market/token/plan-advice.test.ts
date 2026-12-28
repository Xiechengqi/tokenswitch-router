import assert from "node:assert/strict";
import test from "node:test";
import { adviceHidden, adviceText, hideAdvice, noticeAdvice, type PlanAdvice } from "./plan-advice";

const zh = (a: string) => a;
const en = (_a: string, b: string) => b;
const usd = (n: number) => String(Math.round(n * 8_640_000));
const advice = (patch: Partial<PlanAdvice> = {}): PlanAdvice => ({
  family: "openai", days: 14, tokenUnits: usd(32.1), monthlyTokenUnits: usd(68.79), dailyUsd: 30,
  offerId: "sdo_1", shareName: "studio", monthlyPlanUnits: usd(25.2), monthlyExtraUnits: "0",
  savingUnits: usd(41.99), overDays: 0, uncoveredModels: [], ...patch,
});

test("the strip compares 30 days with 30 days and never rounds the saving up", () => {
  const text = adviceText(zh, advice());
  assert.equal(text.title, "换成包月，30 天约省 $41");
  assert.equal(text.body, "最近 14 天 ChatGPT 按量花了 $32.10，折合 30 天约 $68.79。每天 $30 的包月，30 天只要 $25.20。");
  assert.match(adviceText(en, advice()).body, /^You spent \$32\.10 on ChatGPT tokens .* \$25\.20 for 30 days\.$/);
});

test("what the subscription does not carry is named with its price", () => {
  const over = advice({ overDays: 2, monthlyExtraUnits: usd(2.1) });
  assert.ok(adviceText(zh, over).body.endsWith("有 2 天会超出，这部分继续按量，30 天约 $2.10。"));
  assert.match(adviceText(en, { ...over, overDays: 1 }).body, / 1 day goes over it; that part stays pay-as-you-go, about \$2\.10 per 30 days\.$/);
  const both = { ...over, uncoveredModels: ["gpt-x", "gpt-y"] };
  assert.ok(adviceText(zh, both).body.endsWith("有 2 天会超出，gpt-x、gpt-y 不在包月里，这部分继续按量，30 天约 $2.10。"));
  assert.match(adviceText(en, both).body, / 2 days go over it and gpt-x, gpt-y are not included; /);
});

test("a notice shows the advice only when it is complete", () => {
  const got = noticeAdvice({ planAdvice: advice() })!;
  assert.equal(got.zh, "最近 14 天 ChatGPT 按量花了 $32.10；换成每天 $30 的包月，30 天约省 $41。");
  assert.equal(got.href, "/share-market/?offer=sdo_1&dailyUsd=30");
  for (const planAdvice of [undefined, null, "x", {}, { ...advice(), savingUnits: "1.5" }, { ...advice(), dailyUsd: "30" }])
    assert.equal(noticeAdvice({ planAdvice }), null);
});

test("a dismissal lasts 30 days for one product and survives blocked storage", () => {
  const data = new Map<string, string>();
  const store = { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => void data.set(k, v) };
  const now = 1_800_000_000_000, days = 86_400_000;
  assert.equal(adviceHidden(store, "openai", now), false);
  hideAdvice(store, "openai", now);
  assert.equal(adviceHidden(store, "openai", now + 30 * days - 1), true);
  assert.equal(adviceHidden(store, "openai", now + 30 * days), false);
  assert.equal(adviceHidden(store, "anthropic", now), false);
  const blocked = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } };
  hideAdvice(blocked, "openai", now);
  assert.equal(adviceHidden(blocked, "openai", now), false);
});
