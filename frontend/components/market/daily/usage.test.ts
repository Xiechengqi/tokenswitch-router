import assert from "node:assert/strict";
import test from "node:test";
import type { Words } from "./model";
import { dollars, largestRequest, modelRows, reportedText, switchedText, usageNotes, warnsAboutSwitchedExtra, type DayUsage } from "./usage";

const zh: Words = (a) => a;
const en: Words = (_, b) => b;

test("the largest request needs a full quarter before rounding", () => {
  const call = { model: "gpt-6.3-astra", atMs: 0, output: 380_000, amount: "2500" };
  const time = () => "14:20";
  for (const amount of ["2400", "2499", null]) {
    assert.equal(largestRequest({ ...call, amount }, "10000", time, zh), undefined);
  }
  assert.equal(largestRequest(call, "0", time, en), undefined);
  assert.equal(largestRequest(call, "10000", time, zh), "最贵的一次占 25%：GPT-6.3 Astra，14:20，输出 38万 Token");
  assert.equal(largestRequest(call, "10000", time, en), "The largest request used 25% of the day’s total. GPT-6.3 Astra at 14:20, 380K output tokens.");
});

test("five models stay visible and the rest keep their requests and exact amounts", () => {
  const models = Array.from({ length: 8 }, (_, i) => ({ model: String(i), requests: 2, amount: i === 7 ? null : String(10 - i) }));
  assert.deepEqual(modelRows(models.slice(0, 5), zh), models.slice(0, 5));
  assert.deepEqual(modelRows(models, zh).at(-1), { model: "其他 3 个模型", requests: 6, amount: "9" });
  assert.equal(modelRows(models, en).at(-1)?.model, "3 other models");
  assert.equal(modelRows([...models.slice(0, 5), models[7]], en).at(-1)?.amount, null);
  assert.equal(dollars(null), "—");
  assert.equal(dollars("125000000"), "$0.000125");
});

test("usage notes distinguish missing prices, unmatched money and expired logs", () => {
  const day: DayUsage = { expired: false, usedPicos: "120000000000", otherPicos: "0", models: [], requests: { latest: [], expensive: [] } };
  assert.deepEqual(usageNotes(day, false, zh), []);
  day.models.push({ model: "unknown", amount: null, requests: 1, input: 1, cached: 0, output: 0 });
  day.otherPicos = day.usedPicos;
  assert.deepEqual(usageNotes(day, false, zh), ["标为 — 的模型没有定价，不占额度", "还有 $0.12 没对上请求"]);
  assert.match(usageNotes(day, false, en)[1], /\$0\.12.*matched/);
  assert.doesNotMatch(usageNotes(day, true, en).join(" "), /quota/);
  const expired = { expired: true, usedPicos: day.usedPicos } as const;
  assert.deepEqual(usageNotes(expired, false, zh), ["这天的请求记录已过期"]);
  assert.deepEqual(usageNotes(expired, false, en), ["Request logs for this day have expired."]);
});

test("switched requests explain names, cost direction and the warning threshold", () => {
  const model = {
    model: "claude-opus-4-6", amount: "6000000000000", requests: 12, input: 0, cached: 0, output: 0,
    switched: { requests: 12, extra: "3100000000000", names: ["claude-haiku-4-5-20251001"] },
  };
  assert.equal(switchedText(model, zh), "其中 12 次请求的是 Claude Haiku 4.5，由这个模型回答，多用约 $3.10");
  assert.equal(switchedText({ ...model, switched: { ...model.switched, extra: "-3100000000000" } }, en), "12 requests asked for Claude Haiku 4.5 and were answered by this model, saving about $3.10");
  assert.equal(switchedText({ ...model, switched: { ...model.switched, extra: null } }, zh), "其中 12 次请求的是 Claude Haiku 4.5，由这个模型回答");
  const day: DayUsage = { expired: false, usedPicos: "10000000000000", otherPicos: "0", models: [model], requests: { latest: [], expensive: [] } };
  assert.equal(warnsAboutSwitchedExtra(day), true);
  assert.equal(warnsAboutSwitchedExtra({ ...day, usedPicos: "20000000000000" }), false);
  assert.equal(warnsAboutSwitchedExtra({ ...day, models: [{ ...model, switched: { ...model.switched, extra: "499000000000" } }] }), false);
});

test("only requests with a Router finding show the upstream model ID", () => {
  const call = { reportedModel: "gpt-5.4-mini" };
  assert.equal(reportedText(call, zh), "上游报告的模型：gpt-5.4-mini");
  assert.equal(reportedText(call, en), "Upstream reported gpt-5.4-mini");
  assert.equal(reportedText({}, zh), undefined);
  assert.equal(reportedText({ reportedModel: "" }, en), undefined);
});
