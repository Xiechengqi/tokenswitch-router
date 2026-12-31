import assert from "node:assert/strict";
import test from "node:test";
import { forecastText, limitTiming } from "./account-forecast";

const day = Date.UTC(2027, 0, 2);
const weekly = { window: "seven_day", resetsAtMs: Date.UTC(2027, 0, 6, 12), runsOutMs: day } as const;
const text = (hour: number, locale: string, zone = "UTC") =>
  forecastText({ ...weekly, runsOutMs: day + hour * 3_600_000 }, locale, day - 1, zone);

test("owner estimates use local day parts without clock times", () => {
  for (const [hour, zh, en] of [
    [0, "凌晨", "early morning"], [6, "上午", "morning"], [12, "下午", "afternoon"], [18, "晚上", "evening"],
  ] as const) {
    for (const at of [hour, hour + 6 - 1 / 60]) {
      assert.equal(text(at, "zh-CN"), `按这几天的平均速度，大约 1月2日${zh} 用完，1月6日 重置`);
      assert.equal(text(at, "en"), `At the recent average rate, it may run out around the ${en} of Jan 2. Resets on Jan 6.`);
    }
  }
  assert.equal(text(0, "en", "America/New_York"), "At the recent average rate, it may run out around the evening of Jan 1. Resets on Jan 6.");
  assert.match(text(20, "zh-CN", "Asia/Shanghai"), /1月3日凌晨/);
  assert.match(text(24, "en"), /the early morning of Jan 3/);
});

test("late projections, exhaustion and the original shop wording", () => {
  assert.equal(forecastText(weekly, "zh-CN", day + 1, "UTC"), "随时可能用完，1月6日 重置");
  assert.match(forecastText(weekly, "en", day + 1), /at any time/);
  const full = { ...weekly, runsOutMs: null };
  assert.equal(forecastText(full, "zh-CN", day, "UTC"), "本周额度已用完，1月6日 重置");
  assert.match(forecastText(full, "en"), /weekly quota is used up/);
  const month = { ...full, window: "30_day" } as const;
  assert.match(forecastText(month, "zh-CN"), /本期额度已用完/);
  assert.match(forecastText(month, "en"), /30-day quota is used up/);
  assert.deepEqual(limitTiming("D1", "D2"), ["照现在的速度约 D1 用完，D2 重置", "At this rate it may run out around D1. Resets at D2"]);
  assert.deepEqual(limitTiming(null, "D2"), ["D2 重置", "Resets at D2"]);
});
