import assert from "node:assert/strict";
import test from "node:test";
import { axisTop, DAYS, PALETTE, seriesOf, trend } from "./trend";

const model = (name: string, units: number, requests = 1) => ({ model: name, monthUnits: String(units), requests });

test("the seven costliest models get colors that do not depend on their rank", () => {
  const nine = "abcdefghi".split("").map((n, i) => model(n, i));
  const series = seriesOf(nine);
  assert.deepEqual(series.map((s) => s.model).join(""), "cdefghi");
  assert.deepEqual(
    series.map((s) => s.color),
    PALETTE,
  );
  // A new order of cost keeps every color.
  assert.deepEqual(
    seriesOf(nine.map((m) => ({ ...m, monthUnits: String(9 - Number(m.monthUnits)) })).slice(2)),
    series,
  );
  // A seller has one row per Share.
  assert.equal(seriesOf([model("a", 1), model("a", 2)]).length, 1);
});

test("days without orders stay as empty columns and the rest is folded together", () => {
  const rows = [
    { day: 100, model: "a", requests: 2, units: "30" },
    { day: 100, model: "x", requests: 1, units: "5" },
    { day: 100, model: "y", requests: 1, units: "6" },
    { day: 71, model: "a", requests: 1, units: "0" },
    { day: 70, model: "a", requests: 9, units: "900" },
  ];
  const days = trend(rows, 100, seriesOf([model("a", 1)]));
  assert.equal(days.length, DAYS);
  assert.deepEqual([days[0].day, days[29].day], [71, 100]);
  assert.deepEqual(
    days[29].parts.map((p) => [p.model, p.units]),
    [
      ["a", 30n],
      ["", 11n],
    ],
  );
  assert.deepEqual([days[29].total, days[29].requests], [41n, 4]);
  assert.deepEqual([days[0].parts, days[0].requests], [[], 1]);
});

test("the axis ends on a round amount", () => {
  assert.equal(axisTop(0n), 86400n);
  assert.equal(axisTop(8_640_000n), 8_640_000n);
  assert.equal(axisTop(8_640_001n), 17_280_000n);
  assert.equal(axisTop(30_000_000n), 43_200_000n);
});
