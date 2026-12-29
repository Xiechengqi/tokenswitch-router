import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n-all";
import type { ModelRouteTrafficEvent, UserModelRoutingShare } from "@/lib/types";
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
    status="ready" protocolLabel={() => "OpenAI"} ruleExists={id => id !== "gone"} onOpenRule={() => {}} locale={locale} t={t} {...props} />);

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

  test(`${locale}: a 200 keeps its code and explains how the answer ended`, () => {
    const row = { ...events[0], phase: "complete" as const };
    for (const answerEnd of ["upstream_error", "timeout", "connection_lost", "ended_early", "client_left"] as const) {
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
    assert.ok(pinned.includes(t("gateway.why.limited")) && pinned.includes(t("gateway.why.answered")));
    assert.ok(pinned.includes(t("gateway.why.firstByte", { first: "2.4", total: "9.1" })));
    assert.ok(pinned.includes(t("gateway.why.openRule")));
    const inherited = render({ initialOpen: "3" });
    assert.ok(inherited.includes(t("gateway.why.inherited", { agent: "Codex" })), "the default rules are named as such");
    assert.ok(inherited.includes(t("gateway.why.answering")));
    const unmatched = render({ initialOpen: "1" });
    assert.ok(unmatched.includes(t("gateway.why.noRule", { model: "unknown-model" })));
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
    const html = renderAttempts([timeout, final]);
    assert.match(html, /text-rose-700[^>]*>[\s\S]*>504</);
    assert.ok(html.includes(locale === "en" ? "No response after 120s, trying the next one" : "等了 120 秒没有回应，换下一个"));
    assert.ok(html.includes(locale === "en" ? ">No response after 12.5s<" : ">等了 12.5 秒没有回应<"));
    assert.ok(html.includes(t("gateway.requests.success", { rate: 0 })));
    const old = renderAttempts([{ ...timeout, reason: undefined }, { ...final, reason: undefined }]);
    assert.ok(old.includes(t("gateway.why.failedNext")) && old.includes(t("gateway.why.failed")));
  });

  test(`${locale}: quota hops keep 403 in amber, with daily wording only for a known subscription`, () => {
    const row = events[1];
    const quota = { ...row.attempts[0], statusCode: 403, reason: "quota" as const };
    const myQuota = { limitUsd: 20, usedPicos: "0", resetsAtMs: Date.UTC(2030, 0, 2), exhausted: true, subscriptionId: "sub" };
    for (const daily of [false, true]) for (const last of [false, true]) {
      const event = { ...row, statusCode: last ? 403 : 200, targetShareId: last ? "a" : "b", attempts: last ? [quota] : [quota, row.attempts[1]] };
      const html = render({ events: [event], initialOpen: row.sequence,
        shares: daily ? [{ ...shares[0], myQuota }, shares[1]] : shares }).replaceAll("&#x27;", "'");
      assert.match(html, /text-amber-800[^>]*>[\s\S]*>403</);
      assert.ok(html.includes(daily ? t(last ? "gateway.quota.used" : "gateway.why.dailyQuotaNext")
        : t(last ? "gateway.why.quota" : "gateway.why.quotaNext")));
      assert.ok(!html.includes(t("gateway.why.failedNext")));
      assert.ok(html.includes(t("gateway.requests.success", { rate: last ? 0 : 100 })));
    }
    const old = render({ events: [{ ...row, attempts: [{ ...quota, reason: undefined }, row.attempts[1]] }], initialOpen: row.sequence });
    assert.ok(old.includes(t("gateway.why.failedNext")));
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
