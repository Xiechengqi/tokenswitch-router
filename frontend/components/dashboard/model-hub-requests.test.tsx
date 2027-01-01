import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n-all";
import { requestRuleAction, type RoutingDraft } from "@/lib/model-routing-view";
import type { GatewayRequestPage, ModelRouteAttempt, ModelRouteTrafficEvent, UserModelRoutingShare } from "@/lib/types";
import { gatewayRequestHistory, historyRangeTools, LIVE_REQUESTS, type RequestFilters } from "@/lib/use-gateway-request-history";
import { ModelHubRequests, ModelHubRequestView } from "./model-hub-requests";

// Static markup only: no browser, screenshots or UI automation.
function translator(locale: AppLocale) {
  return (key: MessageKey, params?: Record<string, string | number>) =>
    Object.entries(params || {}).reduce((text, [name, value]) => text.replaceAll(`{${name}}`, String(value)), messages[locale][key]);
}
const shares = ["a", "b"].map(id => ({ shareId: id, shareName: id, subdomain: `${id}-share`, apps: ["codex"], access: "owner",
  directApiUrl: "", freeAccess: false, isOnline: true })) as UserModelRoutingShare[];
const startedAt = new Date().toISOString();
const events: ModelRouteTrafficEvent[] = [
  { sequence: "3", appType: "codex", requestedModel: "gpt-live", routeId: "r", revision: 1, matchedWildcard: true, startedAt,
    phase: "streaming", statusCode: 200, targetShareId: "a", position: 0, continuedSearch: false, headersMs: 800, agentKey: "codex", matchedLayer: "default", inherited: true,
    attempts: [{ targetShareId: "a", position: 0, outcome: "response", statusCode: 200, durationMs: 800 }] },
  { sequence: "2", appType: "codex", requestedModel: "gpt-pinned", routeId: "r2", revision: 1, matchedWildcard: false, startedAt,
    phase: "complete", statusCode: 200, targetShareId: "b", position: 1, continuedSearch: true, headersMs: 2_400, durationMs: 9_100, agentKey: "pi", matchedLayer: "agent",
    attempts: [
      { targetShareId: "a", position: 0, outcome: "response", statusCode: 429, durationMs: 300 },
      { targetShareId: "b", position: 1, outcome: "response", statusCode: 200, durationMs: 2_100 },
    ] },
  { sequence: "1", appType: "codex", requestedModel: "unknown-model", matchedWildcard: false, startedAt, phase: "complete",
    statusCode: 404, errorCode: "user_model_route_not_configured", continuedSearch: false, attempts: [], durationMs: 0 },
];

const current: RoutingDraft = { agentLayers: [], routes: events.slice(0, 2).map(event => ({
  appType: event.appType, clientId: event.routeId!, requestedModel: event.requestedModel, targetShareId: "a", candidates: [],
})) };
const actions = (draft = current, saved = draft, eligibleShares = shares) => (event: ModelRouteTrafficEvent) =>
  requestRuleAction(event, { enabled: true, revision: 1, apiBaseUrl: "", eligibleShares, routes: [], agentDetection: { mode: "route", ruleset: "" } }, draft, saved);

for (const locale of ["en", "zh-CN"] as const) {
  const t = translator(locale);
  const render = (props: Partial<Parameters<typeof ModelHubRequests>[0]> = {}) => renderToStaticMarkup(<ModelHubRequests events={events} shares={shares}
    status="ready" protocolLabel={() => "OpenAI"} ruleAction={actions()} onOpenRule={() => {}} locale={locale} t={t} {...props} />).replaceAll("&#x27;", "'");
  const next = (reason: string) => locale === "en" ? `${reason}, trying the next one` : `${reason}，换下一个`;

  test(`${locale}: the model cell and explanation use the recorded dispatch, even after edits and deletion`, () => {
    const answerModel = "glm-" + "long".repeat(40);
    const changed: UserModelRoutingShare = { ...shares[0], appCapabilities: [
      { app: "codex", kind: "official_oauth", modelPolicy: { mode: "single", upstreamModel: "new-setting" } },
    ] };
    const base = events[0];
    const used = locale === "en" ? "Used" : "实际用";
    const note = t("gateway.why.usedModel", { model: answerModel });
    const explanation = locale === "en" ? `Your tool asked for gpt-live. This Share always answers with ${answerModel}.`
      : `你的工具请求的是 gpt-live，这份 Share 固定用 ${answerModel} 回答。`;
    for (const [phase, statusCode] of [["complete", 200], ["complete", 400], ["streaming", 200], ["routing", undefined]] as const) {
      const row: ModelRouteTrafficEvent = { ...base, phase, statusCode, targetShareId: phase === "routing" ? undefined : "a",
        attempts: [{ ...base.attempts[0], outcome: phase === "routing" ? "waiting" : "response", statusCode, answerModel }] };
      for (const current of [[changed], [], shares]) {
        const props = { events: [row], shares: current };
        const closed = render(props);
        assert.ok(closed.includes(`title="gpt-live">gpt-live</span><span class="truncate text-[11px] text-slate-500" title="${answerModel}">${used} <span class="font-mono">${answerModel}</span>`));
        assert.ok(!closed.includes(explanation) && !closed.includes(note));
        const open = render({ ...props, initialOpen: row.sequence });
        assert.ok(open.includes(note) && open.includes(explanation) && !open.includes("new-setting"));
        assert.equal(open.includes(t("gateway.why.fixedModelFailure")), statusCode === 400);
      }
    }
    // Both matching models and older records omit the field, even for a Share now fixed to another model.
    for (const current of [shares, [changed]]) {
      const html = render({ events: [base], initialOpen: base.sequence, shares: current });
      assert.ok(!html.includes(`>${used} `) && !html.includes("new-setting") && !html.includes("text-[11px] text-slate-500\" title="));
    }
  });

  test(`${locale}: each forward gets its own model and skipped attempts cannot replace the last one`, () => {
    const base = events[1];
    const first = { ...base.attempts[0], answerModel: "up-first" };
    const last = { ...base.attempts[1], answerModel: "up-last" };
    const skipped: ModelRouteAttempt = { targetShareId: "gone", position: 2, outcome: "offline", durationMs: 0, answerModel: "ignored" };
    const props = { events: [{ ...base, attempts: [first, last, skipped], targetShareId: undefined }] };
    const closed = render(props);
    assert.ok(closed.includes("up-last") && !closed.includes("up-first") && !closed.includes("ignored"));
    const open = render({ ...props, initialOpen: base.sequence });
    assert.ok(open.includes(t("gateway.why.usedModel", { model: "up-first" })));
    assert.ok(open.includes(t("gateway.why.usedModel", { model: "up-last" })));
    assert.ok(open.includes(t("gateway.why.fixedModel", { requested: base.requestedModel, model: "up-last" })));
    assert.ok(!open.includes("ignored") && !open.includes(t("gateway.why.fixedModelFailure")));
    const same = { ...base, attempts: [first, base.attempts[1]] };
    assert.ok(!render({ events: [same] }).includes("up-first"));
    const selected = render({ events: [{ ...base, attempts: [first, last], targetShareId: "a", statusCode: 429 }] });
    assert.ok(selected.includes("up-first") && !selected.includes("up-last"));
  });

  test(`${locale}: a missing rule offers the current rule, setup or the Share Market only when expanded`, () => {
    const row = { ...events[2], agentKey: "pi" as const };
    const wildcard = { ...current.routes[0], clientId: "w", requestedModel: "*" };
    const strict: RoutingDraft = { routes: [wildcard], agentLayers: [{ agentKey: "pi", routes: current.routes }] };
    const open = (ruleAction = actions(), event: ModelRouteTrafficEvent = row) =>
      render({ events: [event], initialOpen: row.sequence, ruleAction });
    assert.ok(!render({ events: [row] }).includes(t("gateway.why.setupRule")));
    assert.ok(open().includes(t("gateway.why.setupRule")));
    const own = open(actions(strict));
    assert.ok(own.includes(t("gateway.why.setupRule")) && !own.includes(t("gateway.why.openRule")));
    const conflict = open(actions(strict), { ...row, conflict: true });
    assert.ok(conflict.includes(t("gateway.why.ruleNow")) && conflict.includes(t("gateway.why.openRule")));
    const draft = { ...strict, agentLayers: [{ agentKey: "pi" as const, routes: [{ ...wildcard, clientId: "new:pi" }] }] };
    const unsaved = open(actions(draft, strict));
    assert.ok(unsaved.includes(t("gateway.why.openRule")) && !unsaved.includes(t("gateway.why.ruleNow")));
    assert.ok(open(actions(draft)).includes(t("gateway.why.ruleNow")));
    for (const html of [open(actions(current, current, [])), open(actions(), { ...row, appType: "claude" })]) {
      assert.ok(html.includes(t("gateway.tools.noneReady")) && html.includes(t("gateway.noShare.market")));
      assert.match(html, /href="\/share-market\/?"/);
      assert.ok(!html.includes(t("gateway.why.setupRule")));
    }
    const denied = open(actions(), { ...row, errorCode: "user_model_route_unauthorized" });
    assert.ok(!denied.includes(t("gateway.why.setupRule")) && !denied.includes(t("gateway.noShare.market")));
  });

  test(`${locale}: each request shows its tool and the path it really took`, () => {
    const html = render();
    assert.match(html, /a-share[\s\S]*429[\s\S]*b-share[\s\S]*200/, "the failover chain keeps attempt order");
    assert.ok(html.includes("Codex") && html.includes(">pi<"));
    assert.ok(html.includes(t("gateway.requests.unknown")), "a request without a recognised tool is listed as such");
    assert.ok(html.includes(t("gateway.requests.noRule")));
    assert.ok(html.includes(t("gateway.requests.total", { minutes: 15, count: 3 })));
    assert.ok(html.includes(t("gateway.requests.success", { rate: 50 })), "a running request is not counted as finished");
    assert.ok(html.includes(t("gateway.requests.switched", { count: 1 })));
    assert.match(html, /model-route-dot-live/, "a streaming request is shown as in progress");
    assert.doesNotMatch(html, /role="note"/, "no capture notice by default");
  });

  test(`${locale}: the list and the rule field explain gateway refusals without exposing codes`, () => {
    for (const [errorCode, statusCode, zh, en] of [
      ["user_model_route_not_configured", 404, "没有匹配的规则", "No matching rule"],
      ["tokenswitch_content_policy_blocked", 400, "内容没通过站点审核", "Blocked by this site's content check"],
      ["user_model_route_unauthorized", 403, "规则里的 Share 已没有使用权", "No access to the Share in this rule"],
      ["user_model_route_app_unavailable", 409, "规则里的 Share 不支持这个接口", "The Share in this rule doesn't support this API"],
      ["user_model_route_target_unavailable", 503, "规则里的 Share 不可用", "The Share in this rule is unavailable"],
      ["new_gateway_code", 403, "被网关拒绝", "Refused by the gateway"],
    ] as const) {
      const row = { ...events[2], errorCode, statusCode };
      const text = locale === "en" ? en : zh;
      const closed = render({ events: [row] }), open = render({ events: [row], initialOpen: row.sequence });
      assert.ok(closed.includes(`>${text} ${statusCode}<`), errorCode);
      assert.ok(open.includes(`>${text} <`), errorCode);
      assert.ok(!open.includes(errorCode) && !closed.includes(errorCode));
    }
  });

  test(`${locale}: reasons override HTTP, old and unknown values fall back to HTTP`, () => {
    const cases: [Partial<ModelRouteAttempt>, string, string][] = [
      [{ reason: "tools", statusCode: 403 }, "不提供请求里的内置工具", "Doesn't include the built-in tools in this request"],
      [{ reason: "history", statusCode: 400 }, "打不开这段对话", "Can't open this conversation"],
      [{ reason: "no_model", statusCode: 404 }, "没有这个模型", "Doesn't have this model"],
      [{ reason: "rejected", statusCode: 400 }, "请求被上游拒绝，换 Share 也可能一样", "Refused upstream; another Share may refuse it too"],
      [{ reason: "own_limit", statusCode: 409 }, "你同时发的请求太多", "Too many of your requests at once"],
      [{ reason: "busy", statusCode: 409 }, "正忙，没有空位", "Busy, no free slot"],
      [{ reason: "busy", statusCode: 429 }, "正忙，没有空位", "Busy, no free slot"],
      [{ outcome: "busy", reason: "own_limit", statusCode: 429 }, "你同时发的请求太多", "Too many of your requests at once"],
      [{ outcome: "busy", reason: "busy", statusCode: 429 }, "正忙，没有空位", "Busy, no free slot"],
      [{ outcome: "busy", statusCode: 429 }, "正忙，没有空位", "Busy, no free slot"],
      [{ statusCode: 400 }, "请求不被接受", "Request not accepted"],
      [{ statusCode: 422 }, "请求不被接受", "Request not accepted"],
      [{ statusCode: 401 }, "上游账号验证没通过", "Upstream account sign-in failed"],
      [{ statusCode: 403 }, "被拒绝", "Refused"],
      [{ statusCode: 404 }, "没找到，可能不支持这个模型", "Not found; the model may not be supported"],
      [{ statusCode: 408 }, "超时", "Timed out"],
      [{ statusCode: 504 }, "超时", "Timed out"],
      [{ statusCode: 413 }, "请求太大", "Request too large"],
      [{ statusCode: 429 }, "达到上游限额", "Upstream limit reached"],
      [{ statusCode: 503 }, "暂时不可用", "Temporarily unavailable"],
      [{ statusCode: 529 }, "暂时不可用", "Temporarily unavailable"],
      [{ statusCode: 502 }, "出错", "Error"],
      [{ statusCode: 418 }, "失败", "Failed"],
      [{ reason: "future" as never, statusCode: 413 }, "请求太大", "Request too large"],
      [{ outcome: "future" as never, statusCode: 429 }, "达到上游限额", "Upstream limit reached"],
      [{ outcome: "future" as never, statusCode: 409 }, "失败", "Failed"],
    ];
    for (const [patch, zh, en] of cases) {
      const text = locale === "en" ? en : zh;
      const attempt = { ...events[1].attempts[0], ...patch };
      const row = { ...events[1], targetShareId: "a", attempts: [attempt], statusCode: attempt.statusCode };
      const closed = render({ events: [row] }), open = render({ events: [row], initialOpen: row.sequence });
      const prefix = attempt.outcome === "response" ? "" : `${row.statusCode} `;
      assert.ok(closed.includes(`>${prefix}${text}<`) && closed.includes(String(row.statusCode)), JSON.stringify(patch));
      assert.ok(open.includes(`>${text}<`) && open.includes(`>${row.statusCode}<`), JSON.stringify(patch));
      const switched = { ...events[1], attempts: [attempt, events[1].attempts[1]] };
      const details = render({ events: [switched], initialOpen: row.sequence });
      assert.ok(details.includes(`>${next(text)}<`));
      if (attempt.outcome === "response" && attempt.statusCode === 409) {
        const answered = locale === "en" ? "Answered" : "回答成功";
        const handoff = details.slice(details.indexOf(`>${next(text)}<`));
        assert.match(handoff, /b-share[\s\S]*>200</);
        assert.ok(handoff.includes(`>${answered}<`));
      }
      const compact = render({ events: [switched] });
      assert.ok(!compact.includes(`>${text}<`) && !compact.includes(next(text)));
    }
  });

  test(`${locale}: skipped Shares have explanations and cannot hide the final HTTP result`, () => {
    const row = events[1];
    const busy = { ...row.attempts[0], outcome: "busy", statusCode: 429 } as const;
    const skipped = { ...row.attempts[1], outcome: "offline", statusCode: undefined } as const;
    const limited = { ...row, statusCode: 503, targetShareId: undefined,
      attempts: [{ ...skipped, outcome: "breaker_open", reason: "rate_limited" } as const] };
    const reason = t("gateway.why.skip.rate_limited");
    assert.ok(render({ events: [limited] }).includes(`>503 ${reason}<`));
    assert.ok(render({ events: [limited], initialOpen: row.sequence }).includes(`>${reason}<`));
    for (const outcome of ["offline", "missing", "unauthorized", "model_blocked", "app_unavailable", "breaker_open", "budget_exhausted", "ingress_rejected"] as const) {
      const text = t(`gateway.why.skip.${outcome}`);
      const event = { ...row, statusCode: 503, targetShareId: undefined, attempts: [{ ...skipped, outcome }] };
      assert.ok(text.trim() && render({ events: [event] }).includes(`>503 ${text}<`));
      assert.ok(render({ events: [event], initialOpen: row.sequence }).includes(`>${text}<`));
      const passed = render({ events: [{ ...row, attempts: [{ ...skipped, targetShareId: "a", outcome }, row.attempts[1]] }], initialOpen: row.sequence });
      assert.ok(passed.includes(`>${text}<`) && !passed.includes(next(text)), "a skip never claims it was followed up twice");
    }
    const queued = { ...row, targetShareId: "a", attempts: [busy, skipped], statusCode: 429 };
    assert.ok(render({ events: [queued] }).includes(`>429 ${t("gateway.why.skip.busy")}<`));
    const failed = { ...queued, attempts: [row.attempts[0], skipped] };
    const html = render({ events: [failed] });
    assert.ok(html.includes(`>${t("gateway.why.http.limited")}<`) && !html.includes("b-share"));
  });

  test(`${locale}: waiting and stopping before headers keep the Share and the earlier path`, () => {
    const waiting = locale === "en" ? "Waiting for it to respond" : "正在等它回应";
    const left = locale === "en" ? "No response after 32.5s, then your tool disconnected" : "等了 32.5 秒还没回应，你的工具先断开";
    const first = { targetShareId: "a", position: 0, outcome: "response", statusCode: 504, reason: "no_response", durationMs: 120000 } as const;
    for (const switched of [false, true]) {
      const pending: ModelRouteAttempt = { targetShareId: "b", position: 1, outcome: "waiting", durationMs: 0 };
      const prior = switched ? [first] : [];
      const row: ModelRouteTrafficEvent = { sequence: "4", appType: "codex", requestedModel: "test", routeId: "r", matchedWildcard: true,
        startedAt, phase: "routing", continuedSearch: switched, attempts: [...prior, pending] };
      const compact = render({ events: [row] });
      assert.match(compact, /bg-sky-50 text-sky-800[^>]*><span[^>]*>b-share</);
      assert.ok(!compact.includes(waiting));
      const expanded = render({ events: [row], initialOpen: row.sequence });
      assert.ok(expanded.includes(`>${waiting}<`) && !expanded.includes("—"));
      if (switched) {
        assert.match(compact, /a-share[\s\S]*>504<[\s\S]*b-share/);
        assert.ok(compact.includes(t("gateway.requests.switched", { count: 1 })));
      }
      const stopped: ModelRouteTrafficEvent = { ...row, phase: "interrupted", answerEnd: "client_left", durationMs: 153000,
        attempts: [...prior, { ...pending, outcome: "response", durationMs: 32500 }] };
      for (const initialOpen of [null, row.sequence]) {
        const html = render({ events: [stopped], initialOpen });
        assert.match(html, /bg-slate-50 text-slate-600[^>]*><span[^>]*>b-share</);
        assert.ok(html.includes(left) && !html.includes("—") && !html.includes(waiting));
        if (switched) assert.match(html, /a-share[\s\S]*>504<[\s\S]*b-share/);
      }
    }
  });

  test(`${locale}: a 200 keeps its code and explains how the answer ended`, () => {
    const row = { ...events[0], phase: "complete" as const };
    assert.equal(t("gateway.why.answer.rejected"), locale === "en" ? "Refused during the answer" : "回答里报错：请求被拒绝");
    assert.equal(t("gateway.why.answer.too_long"), locale === "en" ? "Cut off at the time limit" : "回答超过时长上限，被中断");
    for (const answerEnd of ["upstream_error", "timeout", "connection_lost", "ended_early", "client_left", "rejected", "too_long"] as const) {
      const left = answerEnd === "client_left";
      for (const initialOpen of [null, row.sequence]) {
        const html = render({ events: [{ ...row, answerEnd }], initialOpen });
        assert.ok(html.includes(">200<") && html.includes(t(`gateway.why.answer.${answerEnd}`)));
        assert.ok(html.includes(left ? "text-slate-600" : "text-rose-700"));
        assert.ok(!html.includes(t("gateway.why.answered")));
        assert.equal(html.includes(t("gateway.requests.success", { rate: 0 })), !left);
      }
    }
    const legacy = render({ events: [row], initialOpen: row.sequence });
    assert.ok(legacy.includes(t("gateway.why.answered")) && legacy.includes(t("gateway.requests.success", { rate: 100 })));
  });

  test(`${locale}: an opened request explains tool, rule, attempts and time`, () => {
    const pinned = render({ initialOpen: "2" });
    assert.ok(pinned.includes(t("gateway.why.recognized", { agent: "pi" })));
    assert.match(pinned, /pi › OpenAI › <strong[^>]*>gpt-pinned</);
    assert.ok(pinned.includes(next(t("gateway.why.http.limited"))) && pinned.includes(t("gateway.why.answered")));
    assert.ok(pinned.includes(t("gateway.why.firstByte", { first: "2.4", total: "9.1" })));
    assert.ok(pinned.includes(t("gateway.why.openRule")));
    const inherited = render({ initialOpen: "3" });
    assert.ok(inherited.includes(t("gateway.why.inherited", { agent: "Codex" })), "the default rules are named as such");
    assert.ok(inherited.includes(t("gateway.why.answering")));
    const unmatched = render({ initialOpen: "1" });
    assert.ok(unmatched.includes(t("gateway.requests.noRule")));
    assert.ok(unmatched.includes(t("gateway.why.notRecognized")));
    const gone = render({ events: [{ ...events[1], routeId: "gone" }], initialOpen: "2" });
    assert.ok(gone.includes(t("gateway.why.ruleGone")) && !gone.includes(t("gateway.why.openRule")));
  });

  test(`${locale}: only marked 504s explain the wait, using each attempt's duration`, () => {
    const row = events[1];
    const timeout = { ...row.attempts[0], statusCode: 504, durationMs: 120_010, reason: "no_response" as const };
    const final = { ...timeout, ...row.attempts[1], statusCode: 504, durationMs: 12_500 };
    const renderAttempts = (attempts: typeof row.attempts) => render({
      events: [{ ...row, attempts, statusCode: 504 }], initialOpen: row.sequence,
    });
    for (const seconds of [179.5, 330]) {
      const late = renderAttempts([{ ...timeout, durationMs: seconds * 1000 }]);
      assert.ok(late.includes(t("gateway.why.noResponse", { n: seconds })));
    }
    const html = renderAttempts([timeout, final]);
    assert.match(html, /text-rose-700[^>]*>[\s\S]*>504</);
    assert.ok(html.includes(locale === "en" ? "No response after 120s, trying the next one" : "等了 120 秒没有回应，换下一个"));
    assert.ok(html.includes(locale === "en" ? ">No response after 12.5s<" : ">等了 12.5 秒没有回应<"));
    assert.ok(html.includes(t("gateway.requests.success", { rate: 0 })));
    const old = renderAttempts([{ ...timeout, reason: undefined }, { ...final, reason: undefined }]);
    assert.ok(old.includes(next(t("gateway.why.http.timeout"))) && old.includes(`>${t("gateway.why.http.timeout")}<`));
  });

  test(`${locale}: quota hops keep 403 in amber, with daily wording only for a known subscription`, () => {
    const row = events[1];
    const quota = { ...row.attempts[0], statusCode: 403, reason: "quota" as const };
    const myQuota = { limitUsd: 20, usedPicos: "0", resetsAtMs: Date.UTC(2030, 0, 2), exhausted: true, subscriptionId: "sub" };
    for (const daily of [false, true]) for (const last of [false, true]) {
      const event = { ...row, statusCode: last ? 403 : 200, targetShareId: last ? "a" : "b", attempts: last ? [quota] : [quota, row.attempts[1]] };
      const html = render({ events: [event], initialOpen: row.sequence,
        shares: daily ? [{ ...shares[0], myQuota }, shares[1]] : shares });
      assert.match(html, /text-amber-800[^>]*>[\s\S]*>403</);
      const text = t(daily ? "gateway.quota.used" : "gateway.why.quota");
      assert.ok(html.includes(last ? text : next(text)));
      assert.ok(!html.includes(next(t("gateway.why.failed"))));
      assert.ok(html.includes(t("gateway.requests.success", { rate: last ? 0 : 100 })));
    }
    const old = render({ events: [{ ...row, attempts: [{ ...quota, reason: undefined }, row.attempts[1]] }], initialOpen: row.sequence });
    assert.ok(old.includes(next(t("gateway.why.http.refused"))));
  });

  test(`${locale}: observe-only and conflicting detections never claim the tool's own rules`, () => {
    const observed = render({ events: [{ ...events[1], agentKey: "grok", observed: true }], initialOpen: "2" });
    assert.ok(observed.includes(t("gateway.why.observed", { agent: "Grok" })));
    assert.match(observed, new RegExp(`${t("gateway.tools.default")} › OpenAI`));
    const conflict = render({ events: [{ ...events[1], agentKey: null, conflict: true, matchedLayer: "default" }], initialOpen: "2" });
    assert.ok(conflict.includes(t("gateway.why.conflict")));
    assert.ok(conflict.includes(t("modelHub.agent.traffic.conflict")));
  });

  test(`${locale}: empty, unsupported and capture states are spelled out`, () => {
    assert.ok(render({ events: [] }).includes(t("gateway.requests.empty")));
    assert.ok(render({ events: [], status: "unsupported" }).includes(t("modelHub.traffic.unsupported")));
    assert.ok(render({ status: "error" }).includes(t("modelHub.traffic.error")));
    const capture = render({ captureUntil: "2026-11-30T18:00:00Z" });
    assert.match(capture, /role="note"/);
    assert.ok(!capture.includes("{time}"));
    assert.ok(render({ captureUntil: "soon" }).includes("soon"), "an unparsable time is shown as given");
  });

  test(`${locale}: long lists are cut and say how many are left`, () => {
    const many = Array.from({ length: 55 }, (_, index) => ({ ...events[1], sequence: String(100 - index) }));
    const html = render({ events: many });
    assert.equal([...html.matchAll(/<li\b/g)].length, 40);
    assert.ok(html.includes(t("gateway.requests.more", { count: 15 })));
  });
}

const savedEvent = { ...events[1], sequence: "h1", startedAt: "2026-12-31T14:23:45Z", shareNames: { a: "former-a", b: "former-b" } };
const firstPage: GatewayRequestPage = {
  available: true, events: [savedEvent], next: "99:1", oldestAt: savedEvent.startedAt,
  summary: { total: 85, ended: 80, succeeded: 60, switched: 17 }, tools: { pi: 85, codex: 3 },
};
const weekFilters: RequestFilters = { ...LIVE_REQUESTS, range: "7d" };
const olderPage: GatewayRequestPage = {
  available: true, events: [{ ...savedEvent, sequence: "h0", requestedModel: "gpt-older" }], next: "88:2", oldestAt: null,
};
const unavailable: GatewayRequestPage = { available: false, events: [], next: null, oldestAt: null };
type ViewProps = Parameters<typeof ModelHubRequestView>[0];

for (const locale of ["en", "zh-CN"] as const) {
  const t = translator(locale);
  const view = (history: ViewProps["history"], filters: RequestFilters, state: Partial<ViewProps["snapshot"]>, live = events) =>
    renderToStaticMarkup(<ModelHubRequestView events={live} shares={[shares[0]]} status="ready"
      history={history} filters={filters} change={() => {}} initialOpen="h1"
      snapshot={{ page: null, loading: false, state: "idle", tools: state.page?.tools, refresh: async () => {}, more: async () => {}, ...state }}
      protocolLabel={() => "OpenAI"} ruleAction={actions()} onOpenRule={() => {}} locale={locale} t={t} />);
  const render = (history?: ViewProps["history"], range: RequestFilters["range"] = "15m", page: GatewayRequestPage | null = null,
    live = events) => view(history, { ...LIVE_REQUESTS, range }, { page }, live);

  test(`${locale}: both history ranges keep the recorded model of a deleted Share`, () => {
    const past = { ...savedEvent, attempts: [savedEvent.attempts[0], { ...savedEvent.attempts[1], answerModel: "archived" }] };
    for (const range of ["24h", "7d"] as const) {
      const html = render("on", range, { ...firstPage, events: [past] });
      assert.ok(html.includes(`${t("gateway.requests.used")} <span class="font-mono">archived</span>`));
      assert.ok(html.includes(t("gateway.why.fixedModel", { requested: past.requestedModel, model: "archived" })));
    }
  });

  test(`${locale}: both history ranges use today's rules for a past miss`, () => {
    for (const range of ["24h", "7d"] as const) {
      const past = { ...events[2], sequence: "h1", startedAt: savedEvent.startedAt };
      const show = (event: ModelRouteTrafficEvent) => render("on", range, { ...firstPage, events: [event] });
      assert.ok(show(past).includes(t("gateway.why.setupRule")));
      const matched = show({ ...past, requestedModel: events[0].requestedModel });
      assert.ok(matched.includes(t("gateway.why.ruleNow")) && matched.includes(t("gateway.why.openRule")));
    }
  });

  test(`${locale}: old and disabled Routers keep the live-only toolbar`, () => {
    for (const mode of [undefined, "off"] as const) {
      const html = render(mode);
      assert.ok(html.includes(t("gateway.requests.retention")));
      assert.ok(!html.includes(t("gateway.requests.day")));
      assert.ok(!html.includes(t("gateway.requests.range")));
    }
    const empty = render("on", "15m", null, []);
    for (const key of ["live", "day", "week", "earlier", "liveEmpty", "emptyHint", "seeDay"] as const) {
      assert.ok(empty.includes(t(`gateway.requests.${key}`)));
    }
    assert.ok(!empty.includes(t("gateway.requests.retention")));
  });

  test(`${locale}: historical rows show local dates, saved names and full-range totals`, () => {
    const time = new Date(savedEvent.startedAt).toLocaleString(locale, {
      month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
    });
    for (const range of ["24h", "7d"] as const) {
      const html = render("on", range, firstPage);
      const title = t(range === "24h" ? "gateway.requests.day" : "gateway.requests.week");
      assert.ok(html.includes(t("gateway.requests.historyTotal", { range: title, count: 85 })));
      assert.ok(html.includes(t("gateway.requests.switched", { count: 17 })));
      assert.ok(html.includes(t("gateway.requests.success", { rate: 75 })));
      assert.ok(html.includes(t("gateway.requests.oldest", { time })));
      assert.ok(html.includes(t("gateway.requests.kept")) && html.includes(t("gateway.requests.refresh")));
      assert.ok(html.includes(t("gateway.requests.loadMore")));
      assert.ok(html.includes(`>${time}</time>`) && !/<time[^>]*max-sm:hidden/.test(html));
      assert.ok(html.includes("a-share") && !html.includes("former-a"));
      assert.equal(html.split("former-b").length - 1, 2, "both the row and the expanded reason show the saved name");
      assert.ok(!html.includes("gpt-live"));
    }
    const noNames = render("on", "24h", { ...firstPage, next: null, events: [{ ...savedEvent, shareNames: {} }] });
    assert.match(noNames, />b<\/span>/);
    assert.ok(!noNames.includes(t("gateway.requests.loadMore")));
  });

  test(`${locale}: write failures, missing history and empty snapshots have distinct states`, () => {
    assert.ok(render("failing").includes(t("gateway.requests.failing")));
    const readable = render("failing", "7d", firstPage);
    assert.ok(readable.includes("gpt-pinned") && readable.includes(t("gateway.requests.behind")));
    const fallback = render("on", "24h", unavailable);
    assert.ok(fallback.includes(t("gateway.requests.unavailable")) && fallback.includes(t("common.retry")));
    assert.ok(fallback.includes("gpt-live") && !fallback.includes(t("gateway.requests.retention")));
    const empty = render("on", "7d", { ...firstPage, events: [], tools: {}, next: null, oldestAt: null,
      summary: { total: 0, ended: 0, succeeded: 0, switched: 0 } });
    assert.ok(empty.includes(t("gateway.requests.historyEmpty")) && !empty.includes("gpt-live"));
    assert.ok(!empty.includes(t("gateway.requests.switched", { count: 0 })));
  });

  test(`${locale}: zero Share switches are hidden in both live and saved lists`, () => {
    const zero = t("gateway.requests.switched", { count: 0 });
    const live = render("on", "15m", null, [events[2]]);
    const saved = render("on", "24h", { ...firstPage, events: [{ ...events[2], sequence: "h2" }],
      summary: { total: 1, ended: 1, succeeded: 0, switched: 0 } });
    for (const html of [live, saved]) {
      assert.ok(html.includes("unknown-model") && !html.includes(zero));
    }
  });

  test(`${locale}: paging errors keep earlier pages and retry the same cursor`, async () => {
    const cursors: string[] = [];
    const history = gatewayRequestHistory(weekFilters, async search => {
      const before = search.get("before");
      if (!before) return firstPage;
      cursors.push(before);
      if (cursors.length === 1) return olderPage;
      if (cursors.length === 2) throw new Error("offline");
      if (cursors.length === 3) return unavailable;
      return { ...olderPage, events: [{ ...savedEvent, sequence: "h3" }], next: null };
    });
    await history.refresh();
    await history.more();
    const loaded = history.snapshot().page;
    for (const error of ["offline", "unavailable"]) {
      await history.more();
      const snapshot = history.snapshot();
      assert.equal(snapshot.page, loaded, error);
      assert.ok(snapshot.state === "moreFailed" && !snapshot.loading);
      const html = view("on", weekFilters, snapshot);
      assert.ok(html.includes("gpt-pinned") && html.includes("gpt-older"));
      assert.ok(!html.includes(t("gateway.requests.unavailable")) && !html.includes("gpt-live"));
      assert.ok(html.includes(t("gateway.requests.loadMoreFailed")) && html.includes(t("common.retry")));
      assert.doesNotMatch(html, /<button[^>]*\sdisabled=""/);
    }
    const retry = history.more();
    assert.equal(history.snapshot().state, "loadingMore");
    await retry;
    assert.deepEqual(cursors, ["99:1", "88:2", "88:2", "88:2"]);
    assert.deepEqual(history.snapshot().page?.events.map(event => event.sequence), ["h1", "h0", "h3"]);
    assert.equal(history.snapshot().page?.next, null);
    assert.ok(!view("on", weekFilters, history.snapshot()).includes(t("gateway.requests.loadMoreFailed")));
  });

  test(`${locale}: refresh keeps the open request and all loaded rows until page one replaces them`, async () => {
    let result = firstPage;
    const history = gatewayRequestHistory(weekFilters, async search => search.has("before") ? olderPage : result);
    const html = () => view("on", weekFilters, history.snapshot());
    await history.refresh();
    await history.more();
    const loaded = history.snapshot().page;
    result = { ...firstPage, events: [{ ...savedEvent, sequence: "h2", requestedModel: "gpt-new" }, savedEvent] };
    const refresh = history.refresh();
    const busy = html();
    assert.equal(history.snapshot().page, loaded);
    assert.equal(history.more(), undefined);
    assert.match(busy, /aria-busy="true"/);
    assert.ok(busy.includes("gpt-older") && !busy.includes("gpt-new"));
    assert.match(busy, /aria-expanded="true"[^>]*>[\s\S]*?gpt-pinned[\s\S]*?<dl\b/);
    assert.match(busy, new RegExp(`<button[^>]* disabled=""[^>]*>${t("gateway.requests.refresh")}</button>`));
    assert.match(busy, new RegExp(`<button[^>]* disabled=""[^>]*>${t("gateway.requests.loadMore")}</button>`));
    await refresh;
    const updated = html();
    assert.match(updated, /aria-busy="false"/);
    assert.ok(updated.includes("gpt-new") && !updated.includes("gpt-older"));
    assert.match(updated, /aria-expanded="true"[^>]*>[\s\S]*?gpt-pinned[\s\S]*?<dl\b/);
    result = unavailable;
    const failing = history.refresh();
    const pending = html();
    assert.ok(pending.includes("gpt-new") && !pending.includes(t("gateway.requests.unavailable")));
    await failing;
    const fallback = html();
    assert.ok(fallback.includes(t("gateway.requests.unavailable")) && fallback.includes("gpt-live"));
  });

  test(`${locale}: only tool counts survive filter changes within the same range and viewer`, async () => {
    const scope = { viewerKey: "alice", range: weekFilters.range };
    let counts = historyRangeTools(undefined, { ...scope, tools: firstPage.tools });
    for (const filters of [{ ...weekFilters, tool: "codex" }, { ...weekFilters, tool: "codex", trouble: true }] as const) {
      const row = { ...events[2], sequence: "h4", agentKey: "codex" as const };
      const history = gatewayRequestHistory(filters, async () => ({ ...firstPage, events: [row], tools: { pi: 85, codex: 4 } }));
      const pending = history.refresh();
      const renderCurrent = () => {
        const snapshot = history.snapshot();
        counts = historyRangeTools(counts, { ...scope, tools: snapshot.page?.tools });
        return view("on", filters, { ...snapshot, tools: counts.tools });
      };
      const busy = renderCurrent();
      assert.match(busy, />pi<span[^>]*>85<\/span>/);
      assert.match(busy, filters.trouble ? />Codex<span[^>]*>4<\/span>/ : />Codex<span[^>]*>3<\/span>/);
      assert.ok(busy.includes(filters.trouble ? ">89</span>" : ">88</span>") && busy.includes(t("common.loading")));
      assert.equal(history.snapshot().page, null);
      assert.doesNotMatch(busy, /gpt-pinned|gpt-live|unknown-model|<ol\b/);
      await pending;
      const updated = renderCurrent();
      assert.ok(updated.includes("unknown-model") && !updated.includes("gpt-pinned") && updated.includes(">89</span>"));
    }
    for (const changed of [{ ...scope, range: "24h" }, { ...scope, viewerKey: "bob" }] as const) {
      const { tools } = historyRangeTools(counts, { ...changed, tools: undefined });
      const html = view("on", { ...weekFilters, range: changed.range }, { loading: true, state: "refreshing", tools });
      assert.equal(tools, undefined);
      assert.doesNotMatch(html, />pi<span|>Codex<span|>89<\/span>|gpt-pinned/);
    }
  });
}

test("history requests send only the selected filters and keep first-page counts while paging", async () => {
  const calls: string[] = [];
  const fetchPage = async (search: URLSearchParams) => {
    calls.push(search.toString());
    return search.has("before") ? { available: true, next: null, oldestAt: null, events: [{ ...savedEvent, sequence: "h0" }] } : firstPage;
  };
  await gatewayRequestHistory(LIVE_REQUESTS, fetchPage).refresh();
  assert.equal(calls.length, 0);
  const day = gatewayRequestHistory({ ...LIVE_REQUESTS, range: "24h" }, fetchPage);
  await day.refresh();
  const week = gatewayRequestHistory({ range: "7d", tool: "pi", trouble: true }, fetchPage);
  await week.refresh();
  await week.more();
  assert.deepEqual(calls, ["range=24h", "range=7d&tool=pi&trouble=1", "range=7d&tool=pi&trouble=1&before=99%3A1"]);
  assert.deepEqual(week.snapshot().page?.events.map(e => e.sequence), ["h1", "h0"]);
  assert.deepEqual(week.snapshot().page?.summary, firstPage.summary);
  await week.refresh();
  assert.deepEqual(week.snapshot().page, firstPage);
});

test("a late page cannot overwrite a refresh or follow an account, range or filter change", async () => {
  let release!: (page: GatewayRequestPage) => void;
  const late = new Promise<GatewayRequestPage>(resolve => { release = resolve; });
  const filters = { ...LIVE_REQUESTS, range: "7d" } as const;
  const history = gatewayRequestHistory(filters, async search => search.has("before") ? late : firstPage);
  await history.refresh();
  const pending = history.more();
  assert.ok(history.snapshot().loading);
  assert.equal(history.more(), undefined);
  await history.refresh();
  const old = history.more();
  history.cancel();
  const changed = gatewayRequestHistory({ range: "24h", tool: "codex", trouble: true }, async () => ({ ...firstPage, events: [] }));
  assert.equal(changed.snapshot().page, null);
  await changed.refresh();
  release({ ...firstPage, events: [events[0]] });
  await Promise.all([pending, old]);
  assert.deepEqual(history.snapshot().page, firstPage);
  assert.deepEqual(changed.snapshot().page?.events, []);
});

test("failed history reads can be retried without a live poll", async () => {
  let failed = true;
  const session = gatewayRequestHistory({ ...LIVE_REQUESTS, range: "7d" }, async () => {
    if (failed) throw new Error("offline");
    return firstPage;
  });
  await session.refresh();
  assert.equal(session.snapshot().page?.available, false);
  failed = false;
  await session.refresh();
  assert.deepEqual(session.snapshot().page, firstPage);
});
