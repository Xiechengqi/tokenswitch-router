import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import en from "./i18n-catalogs/en/gateway";
import zh from "./i18n-catalogs/zh-CN/gateway";
import {
  applyTrafficSnapshot,
  EMPTY_TRAFFIC,
  isModelRouteTrafficSnapshot,
  protocolTrafficSummary,
  pruneTraffic,
  routeShareTraffic,
  tokenCountNoteKey,
  TRAFFIC_BUCKETS,
  TRAFFIC_CAPACITY,
  TRAFFIC_WINDOW_MS,
  trafficAgentInfo,
  trafficAgentRouted,
  wasForwarded,
} from "./model-routing-traffic";
import { requestHadFailure, requestTool } from "./model-routing-view";
import type { ModelRouteTrafficEvent, ModelRouteTrafficSnapshot } from "./types";

const now = Date.parse("2026-11-06T12:00:00Z");

test("gateway history columns match the live requests view", () => {
  const cases = JSON.parse(readFileSync(new URL("../../tests/fixtures/gateway-requests.json", import.meta.url), "utf8"));
  for (const { name, event, expected } of cases) {
    const { ended, succeeded } = protocolTrafficSummary([event]);
    assert.deepEqual({
      tool: requestTool(event) || "unknown",
      trouble: requestHadFailure(event),
      outcome: !ended ? 0 : succeeded ? 1 : 2,
      switched: event.attempts.filter(wasForwarded).length > 1,
    }, expected, name);
  }
});
function event(sequence: number, patch: Partial<ModelRouteTrafficEvent> = {}): ModelRouteTrafficEvent {
  return {
    sequence: String(sequence), appType: "codex", requestedModel: "gpt-test", routeId: "r", revision: 1,
    matchedWildcard: false, startedAt: new Date(now - 30_000).toISOString(), phase: "complete", statusCode: 200,
    targetShareId: "a", position: 0, continuedSearch: false, durationMs: 1_000,
    attempts: [{ targetShareId: "a", position: 0, outcome: "response", statusCode: 200, durationMs: 900 }],
    ...patch,
  };
}
function snapshot(events: ModelRouteTrafficEvent[], patch: Partial<ModelRouteTrafficSnapshot> = {}): ModelRouteTrafficSnapshot {
  return { instanceId: "i1", cursor: "10", reset: false, windowSeconds: 900, perUserCapacity: 200, events, ...patch };
}

test("only token counts show the explanation in both languages", () => {
  const key = tokenCountNoteKey(event(1, { tokenCount: true }));
  assert.ok(key);
  assert.equal(zh[key], "只是计算 Token 数，不影响对话用哪份 Share");
  assert.equal(en[key], "Token count only. It does not change which Share your conversations use.");
  assert.equal(tokenCountNoteKey(event(2)), null);
  assert.equal(tokenCountNoteKey(event(3, { tokenCount: false })), null);
});

test("only real JSON snapshots are accepted; an older Router's web app is not", () => {
  assert.equal(isModelRouteTrafficSnapshot(snapshot([])), true);
  assert.equal(isModelRouteTrafficSnapshot({}), false);
  assert.equal(isModelRouteTrafficSnapshot(null), false);
  assert.equal(isModelRouteTrafficSnapshot({ ...snapshot([]), instanceId: "" }), false);
});

test("snapshots merge by sequence, replace on reset or a new process, and sort numerically", () => {
  let state = applyTrafficSnapshot(EMPTY_TRAFFIC, snapshot([event(9), event(10, { phase: "streaming" })], { reset: true }), now);
  assert.deepEqual(state.events.map(item => item.sequence), ["10", "9"]);
  state = applyTrafficSnapshot(state, snapshot([event(10, { phase: "complete" }), event(100)], { cursor: "12" }), now);
  assert.deepEqual(state.events.map(item => item.sequence), ["100", "10", "9"], "100 sorts above 10 and 9");
  assert.equal(state.events[1].phase, "complete", "a phase change replaces the earlier copy");
  assert.equal(state.cursor, "12");
  assert.deepEqual(applyTrafficSnapshot(state, snapshot([event(1)], { reset: true }), now).events.map(item => item.sequence), ["1"]);
  assert.deepEqual(applyTrafficSnapshot(state, snapshot([event(2)], { instanceId: "restarted" }), now).events.map(item => item.sequence), ["2"]);
});

test("pruning keeps in-progress events, drops ended ones past the window and caps the count", () => {
  const old = new Date(now - TRAFFIC_WINDOW_MS - 60_000).toISOString();
  const kept = pruneTraffic([event(1, { startedAt: old }), event(2, { startedAt: old, phase: "streaming" }), event(3)], now);
  assert.deepEqual(kept.map(item => item.sequence), ["3", "2"]);
  const many = Array.from({ length: TRAFFIC_CAPACITY + 5 }, (_, index) => event(index + 1));
  const capped = pruneTraffic(many, now);
  assert.equal(capped.length, TRAFFIC_CAPACITY);
  assert.equal(capped[0].sequence, String(TRAFFIC_CAPACITY + 5));
  const live = pruneTraffic([event(0, { phase: "streaming" }), ...many], now);
  assert.equal(live.length, TRAFFIC_CAPACITY);
  assert.equal(live.at(-1)?.sequence, "0");
});

test("history status follows each live response even without a new event", () => {
  let state = EMPTY_TRAFFIC;
  for (const history of ["on", "failing", "on", "off", undefined] as const) {
    state = applyTrafficSnapshot(state, snapshot([], { history }), now);
    assert.equal(state.history, history);
  }
});

test("protocol summary counts only facts the Router recorded", () => {
  const summary = protocolTrafficSummary([
    event(1), event(2, { statusCode: 429, continuedSearch: true }), event(3, { phase: "streaming" }),
    event(4, { phase: "interrupted", statusCode: 200 }), event(5, { appType: "claude" }),
  ], "codex");
  assert.deepEqual(summary, { total: 4, ended: 3, succeeded: 1, continued: 1, inflight: 1 },
    "an interrupted 200 is not counted as a 2xx completion");
  assert.equal(protocolTrafficSummary([event(1), event(5, { appType: "claude" })]).total, 2, "without a protocol every request counts");
});

test("waiting and leaving before headers each count as a forward without a failed answer", () => {
  for (const stopped of [false, true]) {
    const row = event(2, {
      phase: stopped ? "interrupted" : "routing", answerEnd: stopped ? "client_left" : undefined,
      statusCode: undefined, targetShareId: undefined, position: undefined,
      attempts: [
        { targetShareId: "a", position: 0, outcome: "response", statusCode: 504, reason: "no_response", durationMs: 120000 },
        { targetShareId: "b", position: 1, outcome: stopped ? "response" : "waiting", durationMs: stopped ? 32000 : 0 },
      ],
    });
    const stats = routeShareTraffic([row], "r", now);
    assert.equal(stats.get("a")?.forwarded, 1);
    assert.equal(stats.get("a")?.failed, 1);
    assert.equal(stats.get("b")?.forwarded, 1);
    assert.equal(stats.get("b")?.failed, 0);
    assert.equal(stats.get("b")?.landedAfterFailure, 0);
    const summary = protocolTrafficSummary([event(1), row]);
    assert.equal(summary.ended, 1);
    assert.equal(summary.succeeded, 1);
    assert.equal(summary.inflight, stopped ? 0 : 1);
  }
});

test("queue counters attribute forwards, failures and landings per Share and minute", () => {
  const failover = event(2, {
    startedAt: new Date(now - 3 * 60_000).toISOString(), targetShareId: "b", position: 1, continuedSearch: true,
    attempts: [
      { targetShareId: "a", position: 0, outcome: "response", statusCode: 429, durationMs: 10 },
      { targetShareId: "b", position: 1, outcome: "response", statusCode: 200, durationMs: 20 },
    ],
  });
  const skipped = event(3, {
    targetShareId: "b", position: 1,
    attempts: [
      { targetShareId: "a", position: 0, outcome: "breaker_open", durationMs: 0 },
      { targetShareId: "b", position: 1, outcome: "response", statusCode: 200, durationMs: 20 },
    ],
  });
  const stats = routeShareTraffic([event(1), failover, skipped, event(4, { routeId: "other" })], "r", now);
  assert.deepEqual({ ...stats.get("a")!, buckets: undefined }, { forwarded: 2, failed: 1, landedAfterFailure: 0, buckets: undefined });
  assert.deepEqual({ ...stats.get("b")!, buckets: undefined }, { forwarded: 2, failed: 0, landedAfterFailure: 1, buckets: undefined },
    "a breaker skip is not a forwarded failure, so that landing does not count as after-failure");
  assert.equal(stats.get("a")!.buckets.length, TRAFFIC_BUCKETS);
  assert.equal(stats.get("a")!.buckets[TRAFFIC_BUCKETS - 1], 1, "the current minute holds the 30-second-old request");
  assert.equal(stats.get("a")!.buckets[TRAFFIC_BUCKETS - 4], 1, "the three-minute-old request lands three buckets back");
});

test("a header timeout counts against the silent Share even if the next one answers", () => {
  const timeout = { ...event(1).attempts[0], reason: "no_response" as const, statusCode: 504 };
  const backup = { ...event(1).attempts[0], targetShareId: "b", position: 1 };
  const rows = [event(1, { targetShareId: "b", continuedSearch: true, attempts: [timeout, backup] }),
    event(2, { statusCode: 504, attempts: [timeout] })];
  const traffic = routeShareTraffic(rows, "r", now);
  assert.equal(traffic.get("a")?.failed, 2);
  assert.equal(traffic.get("b")?.landedAfterFailure, 1);
  assert.equal(protocolTrafficSummary(rows).succeeded, 1);
});

test("quota counts as a try, only the final answer determines the request success rate", () => {
  const quota = { ...event(1).attempts[0], reason: "quota" as const, statusCode: 403 };
  const backup = { ...event(1).attempts[0], targetShareId: "b", position: 1 };
  const switched = event(1, { targetShareId: "b", continuedSearch: true, attempts: [quota, backup] });
  const exhausted = event(2, { statusCode: 403, attempts: [quota] });
  const stats = routeShareTraffic([switched, exhausted], "r", now);
  assert.equal(stats.get("a")?.forwarded, 2);
  assert.equal(stats.get("a")?.failed, 0);
  assert.equal(stats.get("b")?.landedAfterFailure, 0);
  assert.deepEqual(protocolTrafficSummary([switched, exhausted]), { total: 2, ended: 2, succeeded: 1, continued: 1, inflight: 0 });
  const old = event(3, { statusCode: 403, attempts: [{ ...quota, reason: undefined }] });
  assert.equal(routeShareTraffic([old], "r", now).get("a")?.failed, 1);
});

test("request problems cost a try, but only Share failures count toward a recovery", () => {
  for (const [statusCode, reason, failed] of [
    [403, "tools", 0], [403, "rejected", 0], [429, "own_limit", 0],
    [409, "busy", 1], [409, "own_limit", 0],
    [400, "history", 0], [403, "no_model", 0], [404, "no_model", 0], [404, undefined, 1],
    [400, undefined, 0], [413, undefined, 0], [422, undefined, 0],
    [429, "busy", 1], [429, undefined, 1], [403, undefined, 1],
  ] as const) {
    const attempt = { ...event(1).attempts[0], statusCode, reason };
    const backup = { ...event(1).attempts[0], targetShareId: "b", position: 1 };
    const rows = [event(1, { statusCode, attempts: [attempt] }),
      event(2, { targetShareId: "b", continuedSearch: true, attempts: [attempt, backup] })];
    const stats = routeShareTraffic(rows, "r", now);
    assert.equal(stats.get("a")?.forwarded, 2);
    assert.equal(stats.get("a")?.failed, 2 * failed);
    assert.equal(stats.get("b")?.landedAfterFailure, failed);
    assert.deepEqual(protocolTrafficSummary(rows), { total: 2, ended: 2, succeeded: 1, continued: 1, inflight: 0 });
  }
  const queued = event(3, { statusCode: 429, attempts: [{ ...event(1).attempts[0], statusCode: 429, outcome: "busy", reason: "busy" }] });
  assert.equal(routeShareTraffic([queued], "r", now).size, 0);
  assert.equal(protocolTrafficSummary([queued]).succeeded, 0);
});

test("Agent fields default to null / false when an older Router omits them", () => {
  assert.deepEqual(trafficAgentInfo(event(1)), {
    agentKey: null, variant: null, conflict: false,
    matchedLayer: null, inherited: false, ruleset: "", observed: false,
  });
  // Unknown values from a newer Router read as absent rather than breaking the row.
  const odd = trafficAgentInfo(event(2, {
    agentKey: "cursor" as never, matchedLayer: "other" as never, variant: "",
  }));
  assert.equal(odd.agentKey, null);
  assert.equal(odd.matchedLayer, null);
  assert.equal(odd.variant, null);
  const full = trafficAgentInfo(event(3, {
    agentKey: "grok", variant: "cli", conflict: false,
    matchedLayer: "default", inherited: true, ruleset: "r7", observed: false,
  }));
  assert.deepEqual(full, {
    agentKey: "grok", variant: "cli", conflict: false,
    matchedLayer: "default", inherited: true, ruleset: "r7", observed: false,
  });
});

test("only detections that picked the layer count as routed", () => {
  const routed = event(1, { agentKey: "codex" });
  const fingerprint = event(2, { agentKey: "codex", inherited: true, matchedLayer: "default" });
  const observed = event(3, { agentKey: "codex", observed: true });
  const conflict = event(4, { agentKey: null, conflict: true });
  assert.equal(trafficAgentRouted(trafficAgentInfo(routed)), true);
  assert.equal(trafficAgentRouted(trafficAgentInfo(fingerprint)), true);
  assert.equal(trafficAgentRouted(trafficAgentInfo(observed)), false, "observe mode did not pick the layer");
  assert.equal(trafficAgentRouted(trafficAgentInfo(conflict)), false);
  assert.equal(trafficAgentRouted(trafficAgentInfo(event(6))), false);
});

test("two unfinished 200s and a success give 33%, even when another caller left", () => {
  const events = [
    event(1, { answerEnd: "upstream_error" }),
    event(2, { phase: "interrupted", answerEnd: "connection_lost" }),
    event(3),
    event(4, { phase: "interrupted", answerEnd: "client_left" }),
  ];
  const stats = protocolTrafficSummary(events);
  assert.deepEqual(stats, { total: 4, ended: 3, succeeded: 1, continued: 0, inflight: 0 });
  assert.equal(Math.round(100 * stats.succeeded / stats.ended), 33);
  const share = routeShareTraffic(events, "r", now).get("a")!;
  assert.deepEqual([share.forwarded, share.failed], [4, 2]);
});

test("only the answering Share gets the body failure, earlier attempts keep their HTTP result", () => {
  for (const answerEnd of ["upstream_error", "timeout", "connection_lost", "ended_early", "client_left", "rejected", "too_long", undefined] as const) {
    const row = event(1, { answerEnd, targetShareId: "b", attempts: [
      { targetShareId: "a", position: 0, outcome: "response", statusCode: 429, durationMs: 10 },
      { targetShareId: "b", position: 1, outcome: "response", statusCode: 200, durationMs: 30 },
    ] });
    const stats = routeShareTraffic([row], "r", now);
    assert.equal(stats.get("a")!.failed, 1);
    assert.equal(stats.get("b")!.failed, answerEnd && answerEnd !== "client_left" && answerEnd !== "rejected" ? 1 : 0);
    const summary = protocolTrafficSummary([row]);
    assert.equal(summary.succeeded, answerEnd ? 0 : 1);
    assert.equal(summary.ended, answerEnd === "client_left" ? 0 : 1);
  }
});
