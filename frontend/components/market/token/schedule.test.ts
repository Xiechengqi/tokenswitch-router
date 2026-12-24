import test from "node:test";
import assert from "node:assert/strict";
import { clock, instants, minutes, night, overlaps, samePlan, tonight, wall } from "./schedule";

test("property order cannot turn a quota edit into a change of hours", () => {
  const rule = night();
  const plan = { mode: "weekly" as const, timeZone: "UTC", rules: [rule] };
  assert.ok(
    samePlan(
      { rules: [{ endMinute: 480, startMinute: 1320, days: rule.days }], timeZone: "UTC", mode: "weekly" },
      plan,
    ),
  );
  assert.ok(!samePlan({ ...plan, rules: [night([5])] }, plan));
  assert.ok(!samePlan({ ...plan, timeZone: "Asia/Shanghai" }, plan));
  assert.ok(!samePlan(null, { mode: "always" }));
});

test("seller time zone survives another device, a gap or a repeated hour", () => {
  const zone = "America/New_York";
  assert.deepEqual(instants("2026-03-08T02:10", zone), []);
  assert.deepEqual(instants("2026-11-01T01:35", zone), [
    Date.parse("2026-11-01T05:35Z"),
    Date.parse("2026-11-01T06:35Z"),
  ]);
  assert.equal(wall(Date.parse("2026-12-28T16:30Z"), "Asia/Shanghai"), "2026-12-29T00:30");
  assert.deepEqual(instants("2026-12-28T08:15", "Asia/Kathmandu"), [Date.parse("2026-12-28T02:30Z")]);
  assert.equal(wall(0, "Invalid/Zone"), "");
});
test("tonight and remainder of the night are different one-off intervals", () => {
  const now = Date.parse("2026-12-31T02:35Z");
  assert.deepEqual(tonight(now, "UTC"), { start: "2026-12-31T22:00", end: "2027-01-01T08:00" });
  assert.deepEqual(tonight(now, "UTC", true), { start: "2026-12-31T02:35", startMs: now, end: "2026-12-31T08:00" });
});
test("weekly intervals use start days, reject double coverage and accept touching edges", () => {
  assert.equal(minutes(clock(1320)), 1320);
  assert.equal(minutes(""), -1);
  assert.equal(overlaps([night()]), false);
  assert.equal(overlaps([night([7]), { days: [1], startMinute: 480, endMinute: 600 }]), false);
  assert.equal(overlaps([night([7]), { days: [1], startMinute: 479, endMinute: 600 }]), true);
  assert.equal(overlaps([night([5]), { days: [6, 7], startMinute: 0, endMinute: 1440 }]), true);
});
