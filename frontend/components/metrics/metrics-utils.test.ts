import assert from "node:assert/strict";
import test from "node:test";
import type { MetricsSnapshot, MetricEvent } from "../../lib/types";
import {
  compactTokens, coverageTotal, deltaSeries, fixed, formatNumber, mergeMetricEvents,
  percent, pipelineState, polylineSegments,
} from "./metrics-utils";

test("missing usage stays distinct from a measured zero or a small positive rate", () => {
  assert.equal(compactTokens(null), "—");
  assert.equal(compactTokens(undefined), "—");
  assert.equal(compactTokens(0), "0");
  assert.equal(compactTokens(300 / (7 * 1440)), "<0.1");
  assert.equal(percent(null), "—");
  assert.equal(fixed(undefined), "—");
  assert.equal(formatNumber(undefined), "—");
  assert.equal(coverageTotal({ confirmed: 1, estimated: 2, pending: 3, missing: 4, unknown: 5, breakdown: 1, totalTokens: 0 }), 15);
});

test("a missing bucket or process restart always breaks a counter series", () => {
  assert.deepEqual(deltaSeries([100, null, 102, 104, 2, 2]), [null, null, null, 2, null, 0]);
  assert.deepEqual(deltaSeries([3, 10, 12], ["a", "b", "b"]), [null, null, 2]);
  assert.deepEqual(polylineSegments([1, null, 2], 10, 10, 2), ["0,5", "10,0"]);
});

test("history is unavailable until it has a timestamp", () => {
  assert.equal(pipelineState(null, true), "loading");
  assert.equal(pipelineState(null, false), "stale");
  const snapshot = { enabled: true, sampledAt: 1000, sampleIntervalSecs: 5 } as MetricsSnapshot;
  assert.equal(pipelineState(snapshot, false), "stale");
  assert.equal(pipelineState({ ...snapshot, lastPersistedAt: 999 }, false), "ready");
  assert.equal(pipelineState({ ...snapshot, lastPersistedAt: 10 }, false), "stale");
});

test("different entities and transitions in one second remain visible", () => {
  const base: MetricEvent = { timestamp: 100, kind: "offline", severity: "warning", message: "offline" };
  const a = { ...base, details: { incidentId: "a", transitionId: "t1" } };
  const b = { ...base, details: { incidentId: "b", transitionId: "t2" } };
  const c = { ...base, details: { incidentId: "a", transitionId: "t3" } };
  assert.deepEqual(mergeMetricEvents([{ ...base, details: { incidentId: "a" } }], [a, a, b, c]), [a, b, c]);
});
