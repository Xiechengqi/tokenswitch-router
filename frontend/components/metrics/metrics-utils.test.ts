import assert from "node:assert/strict";
import test from "node:test";
import { messages } from "@/lib/i18n-all";
import type { MetricsSnapshot, MetricEvent } from "../../lib/types";
import {
  compactTokens, coverageTotal, deltaSeries, fixed, formatChartTime, formatNumber, formatShareFailures, mergeMetricEvents,
  metricsRefreshMs, refreshReading, percent, pipelineState, polylineSegments,
} from "./metrics-utils";

test("only range data slows down, keeping live overview numbers on five seconds", () => {
  for (const [range, delay] of Object.entries({ "15m": 5000, "1h": 5000, "6h": 5000, "24h": 30000, "7d": 60000 })) {
    assert.equal(metricsRefreshMs("llm", range), delay);
    assert.equal(metricsRefreshMs("overview", range), delay);
    assert.equal(metricsRefreshMs("overview", range, true), 5000);
    for (const tab of ["host", "router", "clients", "events", "alerts"]) {
      assert.equal(metricsRefreshMs(tab, range), 5000);
    }
  }
});

test("failed refreshes keep the last values and time only for the current range", () => {
  const sample = { data: { rpm: 0, tpm: 4800 }, at: 123 };
  const initial = refreshReading(null, "llm/7d", sample);
  const failed = refreshReading(initial, "llm/7d", null);
  assert.deepEqual(failed, { ...sample, scope: "llm/7d", failed: true });
  assert.deepEqual(refreshReading(failed, "llm/7d", null), failed);
  const next = { data: { rpm: 7, tpm: 9000 }, at: 245 };
  assert.deepEqual(refreshReading(failed, "llm/7d", next), { ...next, scope: "llm/7d", failed: false });
  assert.deepEqual(refreshReading(failed, "llm/24h", null), {
    data: null, at: null, scope: "llm/24h", failed: true,
  });
});

test("refresh hints and stale readings have English and Chinese labels", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    const t = messages[locale];
    const zh = locale === "zh-CN";
    assert.equal(t["metrics.refreshMinute"], zh ? "每分钟更新" : "Updates every minute");
    assert.equal(t["metrics.refreshThirtySeconds"], zh ? "每 30 秒更新" : "Updates every 30 seconds");
    assert.equal(t["metrics.refreshUnavailable"], zh ? "暂时读不到" : "Temporarily unavailable");
    assert.equal(t["metrics.refreshUnavailableAt"].replace("{time}", "08:15"),
      zh ? "暂时读不到。显示的是08:15的数据。" : "Temporarily unavailable. Showing data from 08:15.");
  }
});

test("Share failures use eligible completions and distinguish zero from missing data", () => {
  for (const locale of ["en", "zh-CN"] as const) {
    assert.equal(messages[locale]["metrics.llm.serviceFailures"], locale === "en" ? "Service failures" : "服务失败");
    assert.match(messages[locale]["metrics.panel.shareFailureCounts"], locale === "en" ? /failed \/ eligible/ : /失败数 \/ 可判定请求数/);
    assert.equal(formatShareFailures({ failed: 6, succeeded: 11 }, locale), "6 / 17");
    assert.equal(formatShareFailures({ failed: 0, succeeded: 10 }, locale), "0");
    assert.equal(formatShareFailures(undefined, locale), "—");
  }
});

test("chart ticks and hover times include the local month and day from 24 hours onward", () => {
  const date = new Date(2026, 11, 29, 8, 15, 7);
  for (const locale of ["en", "zh-CN"]) {
    for (const hover of [false, true]) {
      const time = date.toLocaleTimeString(locale, hover ? undefined : { hour: "2-digit", minute: "2-digit" });
      const label = (range: string) => formatChartTime(date.getTime() / 1000, locale, range, hover);
      assert.equal(label("1h"), time);
      assert.equal(label("24h"), `12/29 ${time}`);
      assert.equal(label("7d"), `12/29 ${time}`);
    }
  }
});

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

test("users never inherit the five-second live refresh or a different period's reading", () => {
  for (const range of ["15m", "1h", "7d", "30d"]) {
    assert.equal(metricsRefreshMs("users", range), 60_000);
  }
  const last = refreshReading(null, "7d", { at: 100, data: { totalUsers: 9 } });
  assert.deepEqual(refreshReading(last, "7d", null), { ...last, failed: true });
  assert.equal(refreshReading(last, "30d", null).data, null);
});
