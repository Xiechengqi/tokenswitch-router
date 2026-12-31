import assert from "node:assert/strict";
import test from "node:test";
import { billOf, microsOf, microsText, reportedOutputRow } from "./bill";
import type { Words } from "./common";

test("only output above the billed count adds a settlement row", () => {
  const zh: Words = (s) => s;
  const en: Words = (_, s) => s;
  const evidence = { source: "both", cutoffMs: 1, reason: "completed", usage: { output: 900 } };
  const usage = { output: 81 };
  const status = "success";
  assert.deepEqual(reportedOutputRow(zh, { status, evidence, usage }), [["上报输出", "900，超过本单上限，按 81 计费"]]);
  assert.deepEqual(reportedOutputRow(en, { status, evidence, usage }), [
    ["Reported output", "900, over the order limit. Billed as 81"],
  ]);
  assert.deepEqual(reportedOutputRow(en, { status, evidence: { ...evidence, usage: { output: 131072 } }, usage: { output: 1234 } }), [
    ["Reported output", "131,072, over the order limit. Billed as 1,234"],
  ]);
  for (const w of [zh, en]) {
    assert.deepEqual(reportedOutputRow(w, { status, evidence, usage: evidence.usage }), []);
    assert.deepEqual(reportedOutputRow(w, { status, evidence, usage: { output: 901 } }), []);
    assert.deepEqual(reportedOutputRow(w, { status, usage }), []);
    assert.deepEqual(reportedOutputRow(w, { status: "buyer_cancelled", evidence, usage }), []);
    assert.deepEqual(reportedOutputRow(w, { status, evidence, usage: null }), []);
  }
});

const rates = {
  input: "4000000",
  output: "20000000",
  cacheRead: "200000",
  cacheWrite5m: "5000000",
  cacheWrite1h: "8000000",
};
const order = (usage: Record<string, number>, dueUnits: string) => ({
  usage,
  dueUnits,
  price: {
    coefficientPpm: 100_000,
    priceRevision: "r",
    priceKey: "k",
    commissionBps: 1000,
    price: {
      rates: { "standard/base": rates, "standard/long": { ...rates, input: "8000000" } },
      longContextThreshold: 10_000,
      longContextInclusive: false,
    },
  },
});

test("a bill adds up to the amount due", () => {
  // From a settled order: 3,007 in, 6,016 cached, 132 out, 13,712 units due.
  const bill = billOf(order({ freshInput: 3007, cacheRead: 6016, output: 132, cacheWrite5m: 0 }, "13712"))!;
  assert.deepEqual(
    bill.lines.map((x) => [x.field, x.tokens, x.rate, microsText(x.amount)]),
    [
      ["freshInput", 3007, "$0.40", "$0.001203"],
      ["cacheRead", 6016, "$0.02", "$0.00012"],
      ["output", 132, "$2.00", "$0.000264"],
    ],
  );
  assert.equal(bill.adjustment, 0n);
  assert.equal(bill.long, false);
  assert.equal(
    bill.lines.reduce((n, x) => n + x.amount, 0n),
    microsOf("13712"),
  );
});

test("a rule shows as its own line, and long context changes the rates", () => {
  const stopped = billOf(order({ freshInput: 5000, output: 1000 }, "8640"))!;
  assert.equal(microsText(stopped.adjustment), "−$0.003");
  const long = billOf(order({ freshInput: 10_001 }, "69127"))!;
  assert.equal(long.long, true);
  assert.equal(long.lines[0].rate, "$0.80");
  assert.equal(long.adjustment, 0n);
});

test("no usage or no price gives no bill", () => {
  assert.equal(billOf(order({}, "0")), null);
  assert.equal(billOf(order({ output: 0 }, "0")), null);
  const o = order({ cacheRead: 5 }, "1");
  o.price.price.rates["standard/base"] = { ...rates, cacheRead: undefined as unknown as string };
  assert.equal(billOf(o), null);
});

test("search and tokens add up to the order charge including a stop adjustment", () => {
  for (const dueUnits of ["55296", "8640"]) {
    const o = order({ freshInput: 1000 }, dueUnits);
    const price = { ...o.price, price: { ...o.price.price, resources: { "tool.web_search": "30000000000" } } };
    const bill = billOf({ ...o, price, searchCount: 2 })!;
    const line = bill.lines.find((l) => l.field === "webSearch")!;
    assert.equal(line.rate, "$0.003");
    assert.equal(microsText(line.amount), "$0.006");
    assert.equal(bill.lines.reduce((n, l) => n + l.amount, bill.adjustment), microsOf(dueUnits));
  }
});

test("a trial itemizes the price absorbed by the seller before the zero payment", () => {
  const paid = order({ freshInput: 3007, cacheRead: 6016, output: 132 }, "13712");
  assert.deepEqual(billOf({ ...paid, dueUnits: "0", trialValueUnits: paid.dueUnits }), billOf(paid));
});
