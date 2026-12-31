import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n-all";
import type { ModelRouteAttempt, ModelRouteTrafficEvent, UserModelRoutingShare } from "@/lib/types";
import { ModelHubRequests } from "./model-hub-requests";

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

for (const locale of ["en", "zh-CN"] as const) {
  const t = translator(locale);
  const render = (props: Partial<Parameters<typeof ModelHubRequests>[0]> = {}) => renderToStaticMarkup(<ModelHubRequests events={events} shares={shares}
    status="ready" protocolLabel={() => "OpenAI"} ruleExists={id => id !== "gone"} onOpenRule={() => {}} locale={locale} t={t} {...props} />).replaceAll("&#x27;", "'");
  const next = (reason: string) => locale === "en" ? `${reason}, trying the next one` : `${reason}，换下一个`;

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
      assert.ok(open.includes(`>${text}</dd>`), errorCode);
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
      [{ statusCode: 429 }, "频率受限", "Rate limited"],
      [{ statusCode: 503 }, "暂时不可用", "Temporarily unavailable"],
      [{ statusCode: 529 }, "暂时不可用", "Temporarily unavailable"],
      [{ statusCode: 502 }, "出错", "Error"],
      [{ statusCode: 418 }, "失败", "Failed"],
      [{ reason: "future" as never, statusCode: 413 }, "请求太大", "Request too large"],
      [{ outcome: "future" as never, statusCode: 429 }, "频率受限", "Rate limited"],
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
