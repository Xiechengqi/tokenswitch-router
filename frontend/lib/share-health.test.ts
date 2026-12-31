import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import {
  OperationalDiagnosis,
  operationalReasonLabel,
  routeCheckLabel,
  shareOperationalSummary,
  shareServiceReadiness,
} from "@/components/dashboard/operational-status";
import { messages, type MessageKey } from "./i18n-all";
import { modelHealthPresentation } from "./share-health";
import { modelHealthTone, modelHealthTitle } from "@/components/dashboard/share-dashboard-utils";
import { ClientProvidersPanel, ShareProvidersPanel } from "@/components/dashboard/share-providers-panel";
import { marketProviderStatusView } from "@/components/dashboard/share-market/market-utils";
import type { ShareMarketAppCapability, ShareMarketListing, ShareModelHealthStatus, ShareView } from "./types";

const now = Date.parse("2026-11-04T10:30:11Z");
function status(overrides: Partial<ShareModelHealthStatus> = {}): ShareModelHealthStatus {
  return { state: "unavailable", appType: "codex", model: "kimi-k3-1", healthFingerprint: "current",
    checkedAt: now / 1000 - 1, staleAt: now / 1000 + 3900,
    statusCode: 429, reasonCode: "upstream_rate_limited", recentResults: ["failed", "failed", "failed"], ...overrides };
}

test("a verified route failure and an HTTP 200 model check stay distinct in the Share drawer", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = {
    shareStatus: "active", isOnline: true, shareId: "demo",
    healthChecks: [{ checkedAt: now / 1000, isHealthy: false }],
    routeHealth: { checkedAt: now / 1000, status: "unhealthy", reason: "probe_public_timeout", consecutiveFailures: 2 },
    modelHealthStatus: status({ state: "healthy", statusCode: 200, reasonCode: "probe_succeeded" }),
  } as ShareView;
  const summary = shareOperationalSummary(share);
  const zh = (key: MessageKey) => messages["zh-CN"][key];
  assert.equal(summary.state, "degraded");
  assert.equal(shareServiceReadiness(share).ready, false);
  assert.match(operationalReasonLabel(summary.primaryReason, zh), /公网路由检查超时/);
  assert.match(modelHealthTone(share).className, /bg-emerald-50/);
  assert.match(modelHealthTitle(share), /HTTP 200/);
  assert.equal(zh("dashboard.modelHealthChecks"), "模型健康检查");
  const html = renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(OperationalDiagnosis, {
      summary: { ...summary, changedAt: new Date(now).toISOString() }, kind: "share", routeHealth: share.routeHealth,
    }),
  }));
  assert.match(html, /Public route timed out/);
  assert.match(html, /Consecutive failures in 10 min · 2/);
  assert.doesNotMatch(html, /Since/);
  assert.match(html, /2026/);
});

test("inconclusive Share probes explain why without marking the model or route down", () => {
  const zh = (key: MessageKey) => messages["zh-CN"][key];
  const pending = { checkedAt: now / 1000, status: "unknown" as const, reason: "probe_public_transport", consecutiveFailures: 1 };
  const share = { shareStatus: "active", isOnline: true, routeHealth: pending } as ShareView;
  assert.equal(shareServiceReadiness(share).ready, true);
  assert.match(routeCheckLabel(pending, zh), /Client 隧道可达.*待复核/);
  assert.match(routeCheckLabel({ ...pending, consecutiveFailures: 0, reason: "probe_router_busy" }, zh), /Router 数据库繁忙/);
  assert.equal(routeCheckLabel({ ...pending, reason: "future_code" }, zh), "路由检查结果未确认");
  assert.equal(routeCheckLabel({ ...pending, status: "unhealthy", reason: "probe_failed" }, zh), "路由连通性检查失败");
});

test("a deferred check explains both the latest attempt and a prior confirmed outage", () => {
  const routeHealth = {
    checkedAt: now / 1000, status: "unknown" as const, reason: "probe_router_busy",
    consecutiveFailures: 0, previousFailureReason: "probe_client_timeout",
  };
  const share = { shareStatus: "active", isOnline: true, routeHealth } as ShareView;
  const summary = shareOperationalSummary(share);
  assert.equal(shareServiceReadiness(share).ready, false);
  const html = renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(OperationalDiagnosis, { summary, kind: "share", routeHealth }),
  }));
  assert.match(html, /Last confirmed failure · Client tunnel recheck timed out/);
  assert.match(html, /Router database busy/);
  assert.doesNotMatch(html, /Consecutive failures/);
});

test("current quota blocks and ordinary limits keep separate reasons", () => {
  const blocked = status({ reasonCode: "quota_blocked" });
  assert.match(modelHealthPresentation(blocked, "zh-CN", now).title, /供应商额度耗尽/);
  assert.match(modelHealthPresentation(blocked, "en", now).title, /Provider quota exhausted/);
  assert.match(modelHealthPresentation(blocked, "en", now).className, /amber/);
  assert.match(modelHealthPresentation(status(), "zh-CN", now).title, /上游限流/);
});

function creditShare(current: ShareModelHealthStatus, lastRequestAtMs?: number) {
  return {
    appType: "codex", modelHealthStatus: current,
    appRuntimes: { codex: {
      quotaBlocked: true, quota: { blockedReason: "credits_used_up" },
      health: { healthy: false, lastStatusCode: 429, lastRequestAtMs },
      modelProbe: { healthFingerprint: "current" },
    } },
  } as unknown as ShareView;
}

test("stale health expires even with a stored credit refusal", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = creditShare(status({ reasonCode: "quota_blocked", staleAt: now / 1000 }), now - 1000);
  assert.equal(modelHealthTone(share, undefined, "zh-CN").label, "模型健康检查已过期");
});

test("unknown health keeps its original presentation despite a credit refusal", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = creditShare(status({ state: "unknown", reasonCode: "awaiting_probe" }), now - 1000);
  assert.equal(modelHealthTone(share, "codex", "zh-CN").label, "模型健康尚未验证");
});

test("a successful live check supersedes an older or undated credit refusal", (t) => {
  t.mock.method(Date, "now", () => now);
  for (const at of [now - 2000, now - 1000, undefined]) {
    const share = creditShare(status({ reasonCode: "quota_blocked" }), at);
    share.liveModelHealthStatus = status({ state: "healthy", source: "server_manual", statusCode: 200, reasonCode: "probe_succeeded" });
    assert.equal(modelHealthTone(share, undefined, "zh-CN").label, "模型检查正常");
    assert.match(modelHealthTitle(share, "codex", "en"), /HTTP 200/);
  }
});

test("a credit refusal after a successful check still shows spent credits", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = creditShare(status({ state: "healthy", statusCode: 200, reasonCode: "probe_succeeded" }), now);
  assert.equal(modelHealthTone(share, undefined, "zh-CN").label, "额度用完");
  assert.equal(modelHealthTone(share, "codex", "en").label, "Credits used up");
});

function bundledShare(): ShareView {
  const provider = { name: "test", bundleId: "both" };
  return {
    ...creditShare(status({ reasonCode: "quota_blocked" }), now),
    appType: "claude", support: { claude: true, codex: true }, bindings: { claude: "a", codex: "b" },
    appProviders: {
      claude: [{ ...provider, app: "claude", id: "a" }],
      codex: [{ ...provider, app: "codex", id: "b" }],
    },
  };
}

test("a bundled provider shows the Codex refusal even when Claude has no check", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = bundledShare();
  const html = renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(ShareProvidersPanel, { share }),
  }));
  assert.match(html, /Credits used up/);
  assert.doesNotMatch(html, /Model health not verified/);

  const claude = { ...share, appProviders: { claude: share.appProviders!.claude }, appRuntimes: {}, modelHealthStatus: undefined };
  const codex = { ...share, appProviders: { codex: share.appProviders!.codex } };
  const panel = () => renderToStaticMarkup(createElement(LocaleProvider, {
    children: createElement(ClientProvidersPanel, { shares: [claude, codex] }),
  }));
  assert.match(panel(), /Credits used up/);
  codex.bindings = { codex: "other" };
  assert.doesNotMatch(panel(), /Credits used up|Provider quota exhausted/);
});

test("without a credit refusal the bundled panel keeps the Share's overall health", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = bundledShare();
  share.appRuntimes = {};
  for (const current of [status(), status({ reasonCode: "quota_blocked" })]) {
    share.modelHealthStatus = current;
    const html = renderToStaticMarkup(createElement(LocaleProvider, {
      children: createElement(ShareProvidersPanel, { share }),
    }));
    assert.ok(html.includes(modelHealthPresentation(current, "en", now).title));
    assert.doesNotMatch(html, /Credits used up/);
  }
});

test("authoritative health uses amber/red/green/gray and expires without a new response", () => {
  for (const [state, color] of [["degraded", "amber"], ["unavailable", "red"], ["healthy", "emerald"], ["unknown", "slate"]] as const) {
    assert.match(modelHealthPresentation(status({ state }), "en", now).className, new RegExp(`bg-${color}-50`));
  }
  assert.match(modelHealthPresentation(status(), "zh-CN", now).title, /上游限流/);
  assert.match(modelHealthPresentation(status(), "en", now).title, /HTTP 429/);
  for (const invalid of [undefined, status({ checkedAt: undefined }), status({ checkedAt: now / 1000 + 1 }),
    status({ staleAt: now / 1000 }), status({ staleAt: NaN }), status({ checkedAt: 0 }),
    status({ state: "toString" as ShareModelHealthStatus["state"] })]) {
    assert.match(modelHealthPresentation(invalid, "en", now).className, /bg-slate-50/);
  }
});

test("Claude-primary share uses actual Codex probe for the overview, not an empty Claude bucket", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = { appType: "claude", modelHealthStatus: status(),
    appRuntimes: { codex: { modelProbe: { healthFingerprint: "current" } } },
    modelHealth: { claude: [], codex: [] } } as unknown as ShareView;
  assert.match(modelHealthTone(share).className, /bg-red-50/);
  assert.match(modelHealthTone(share, "codex").className, /bg-red-50/);
  assert.match(modelHealthTone(share, "claude").className, /bg-slate-50/);
  assert.match(modelHealthTitle(share, undefined, "zh-CN"), /HTTP 429/);
  share.appRuntimes!.codex!.modelProbe!.healthFingerprint = "changed";
  assert.match(modelHealthTone(share, "codex").className, /bg-slate-50/);
  assert.match(modelHealthTone(share).className, /bg-slate-50/);
});

test("missing and stale legacy model checks are never green", (t) => {
  t.mock.method(Date, "now", () => now);
  const share = { modelHealth: { claude: [] } } as unknown as ShareView;
  assert.match(modelHealthTone(share, "claude").className, /bg-slate-50/);
  share.modelHealth!.claude = [{ appType: "claude", actualModel: "model", requestedModel: "model",
    status: "success", checkedAt: now / 1000 - 4000, recentResults: ["success"] }];
  assert.match(modelHealthTone(share, "claude").className, /bg-slate-50/);
});

test("live manual health changes display without replacing canonical cycle evidence", (t) => {
  t.mock.method(Date,"now",()=>now);
  const canonical=status({state:"unknown",checkedAt:undefined,staleAt:undefined,recentResults:[]});
  const live=status({state:"healthy",source:"server_manual",reasonCode:"manual_probe_verified",recentResults:[],latencyMs:123});
  const share={modelHealthStatus:canonical,liveModelHealthStatus:live,
    appRuntimes:{codex:{modelProbe:{healthFingerprint:"current"}}}} as unknown as ShareView;
  assert.match(modelHealthTone(share).className,/bg-emerald-50/);
  assert.equal(share.modelHealthStatus?.state,"unknown");
  assert.match(modelHealthTitle(share,undefined,"zh-CN"),/Server 模型测试/);
  assert.match(modelHealthTone(share,"claude").className,/bg-slate-50/);
  const presentation=modelHealthPresentation(live,"zh-CN",now);
  assert.match(presentation.detailLabel,/手动验证/);
  assert.match(presentation.title,/0\.12s/);
  live.state="degraded"; live.reasonCode="probe_slow";
  assert.match(modelHealthTone(share).className,/bg-amber-50/);
  assert.match(modelHealthPresentation(live,"zh-CN",now).detailLabel,/响应较慢/);
  live.reasonCode="probe_recovering";
  assert.match(modelHealthPresentation(live,"en",now).detailLabel,/Recovering/);
  live.reasonCode="manual_probe_failed";
  assert.equal(modelHealthPresentation(live,"zh-CN",now).detailLabel,"手动检查异常");
  assert.doesNotMatch(modelHealthPresentation(live,"en",now).detailLabel,/verified/i);
  live.reasonCode="upstream_rate_limited";
  assert.equal(modelHealthPresentation(live,"en",now).detailLabel,"Manual check failed");
  live.staleAt=now/1000;
  assert.match(modelHealthTone(share).className,/bg-slate-50/);
});

test("market uses the same live evidence and explains waiting and slow periodic checks", (t) => {
  t.mock.method(Date,"now",()=>now);
  const listing={supportedApps:["codex"],appCapabilities:[{app:"codex",providerName:"P",healthState:"healthy"}],
    modelHealthStatus:status(),liveModelHealthStatus:status({state:"degraded",source:"router_connection_test",reasonCode:"probe_slow"})} as ShareMarketListing;
  const view=marketProviderStatusView(listing,"zh-CN",{unknown:"-",passthrough:"透传"});
  assert.match(view.toneClassName,/bg-amber-50/);
  assert.match(view.healthLabel!,/响应较慢/);
  assert.match(view.panelTitle!,/Router 端到端测试/);
  const waiting=modelHealthPresentation(status({state:"unknown",checkedAt:undefined,staleAt:undefined,reasonCode:"awaiting_probe"}),"zh-CN",now);
  assert.equal(waiting.detailLabel,"等待周期检查");
  const slow=modelHealthPresentation(status({state:"degraded",reasonCode:"probe_degraded"}),"en",now);
  assert.equal(slow.detailLabel,"Slow response");
});

test("market identity richness cannot mask authoritative health or an enabled App failure", (t) => {
  t.mock.method(Date, "now", () => now);
  const caps = [
    { app: "claude", providerName: "Rich primary", subscriptionLevel: "Plan", healthState: "healthy", quota: { tiers: [] } },
    { app: "codex", providerName: "WorkBuddy", healthState: "unavailable" },
  ] as ShareMarketAppCapability[];
  const listing = { supportedApps: ["claude", "codex"], appCapabilities: caps, modelHealthStatus: status() } as ShareMarketListing;
  const labels = { unknown: "-", passthrough: "passthrough" };
  assert.match(marketProviderStatusView(listing, "en", labels).toneClassName, /bg-red-50/);
  listing.modelHealthStatus = status({ state: "degraded", recentResults: ["failed", "success"] });
  assert.match(marketProviderStatusView(listing, "en", labels).toneClassName, /bg-amber-50/);
  delete listing.modelHealthStatus;
  assert.match(marketProviderStatusView(listing, "en", labels).toneClassName, /bg-red-50/);
  listing.supportedApps = ["claude"];
  assert.match(marketProviderStatusView(listing, "en", labels).toneClassName, /bg-emerald-50/);
});

test("successful requests warm a cold Share: 1–2 verifying (amber), 3 verified (green)", () => {
  const warming = modelHealthPresentation(status({ state: "degraded", reasonCode: "request_warming", source: "request",
    statusCode: undefined, recentResults: ["success"] }), "zh-CN", now);
  assert.match(warming.className, /bg-amber-50/);
  assert.equal(warming.label, "已有成功请求，验证中");
  assert.match(warming.detailLabel, /验证中 1\/3/);
  assert.match(warming.title, /由成功请求验证/);
  const verified = modelHealthPresentation(status({ state: "healthy", reasonCode: "request_verified", source: "request",
    statusCode: undefined, recentResults: ["success", "success", "success"] }), "en", now);
  assert.match(verified.className, /bg-emerald-50/);
  assert.match(verified.detailLabel, /Verified by requests/);
  assert.doesNotMatch(verified.detailLabel, /3\/3/);
});
