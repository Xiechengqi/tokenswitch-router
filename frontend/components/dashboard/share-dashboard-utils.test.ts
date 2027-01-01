import "@/lib/i18n-all";
import { buddyQuotaPresentation } from "@/lib/buddy-quota-summary";
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";

import {
  averageRecentLatencyMs,
  clientTunnelDisplayUrl,
  formatLatencySeconds,
  formatCompactQuotaTier,
  formatUnobservedQuotaTier,
  modelHealthTitle,
  modelHealthTone,
  providerAccountIdentity,
  providerAccountLevel,
  providerAccountTierLabel,
  providerQuotaExpiry,
  providerQuotaStatusLine,
  providerStatusIdentity,
  quotaSummary,
  providerQuotaDetails,
  recentSharePerformance,
  requestServiceTierLabel,
  shareOutputThroughput,
  shareAppProviderRuntime,
  utilizationPercentForDisplay,
  buddyOfficialUsageText,
} from "@/components/dashboard/share-dashboard-utils";
import type { ShareRequestLog, ShareUpstreamProvider, ShareView } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";

test("credit refusals replace the upstream text in the panel, with only a future reset", (t) => {
  const now = Date.parse("2026-12-31T12:13:00Z");
  t.mock.method(Date, "now", () => now);
  const blockedUntil = "2027-01-01T00:00:00+08:00";
  const runtime = { quotaBlocked: true, quota: { blockedReason: "credits_used_up", blockedUntil } };
  const share = {
    appType: "codex", appRuntimes: { codex: runtime },
    modelHealth: { codex: [{ status: "failed", statusCode: 429, checkedAt: now / 1000,
      errorMessage: "CodeBuddy upstream error 14018", recentResults: ["failed", "failed", "failed"] }] },
  } as unknown as ShareView;
  for (const locale of ["zh-CN", "en"] as const) {
    const zh = locale === "zh-CN";
    const time = formatDateTime(blockedUntil, locale);
    const label = zh ? "额度用完" : "Credits used up";
    const known = zh ? `账号的额度用完了，${time} 重置。提前补充额度会自动恢复。`
      : `This account has no credits left. They reset at ${time}. It recovers on its own if credits are added sooner.`;
    const unknown = zh ? "账号的额度用完了，补充额度后会自动恢复。"
      : "This account has no credits left. It recovers on its own once credits are added.";
    runtime.quota.blockedUntil = blockedUntil;
    for (const key of [undefined, "codex"] as const) {
      const tone = modelHealthTone(share, key, locale);
      assert.equal(tone.label, label);
      assert.match(tone.className, /amber/);
      assert.equal("detailLabel" in tone && tone.detailLabel, `${label}\n${known}`);
      assert.equal(modelHealthTitle(share, key, locale), known);
    }
    for (const until of ["", "invalid", "2026-12-31T01:00:00Z"]) {
      runtime.quota.blockedUntil = until;
      assert.equal(modelHealthTitle(share, "codex", locale), unknown);
    }
  }
  assert.doesNotMatch(modelHealthTitle(share, "claude", "zh-CN"), /额度用完/);
  runtime.quotaBlocked = false;
  assert.equal(modelHealthTone(share, "codex", "zh-CN").label, "上游限流");
  assert.equal(modelHealthTone(share, "codex", "en").label, "Rate Limited");
});

test("current health reads credits from the bound provider only", () => {
  const now = Math.floor(Date.now() / 1000);
  const provider = { id: "p", app: "codex", name: "test", quotaBlocked: true, quota: { blockedReason: "credits_used_up" } };
  const share = { appType: "codex", bindings: { codex: "p" }, appProviders: { codex: [provider] },
    liveModelHealthStatus: { appType: "codex", reasonCode: "quota_blocked", statusCode: 429,
      checkedAt: now, staleAt: now + 3900, state: "unavailable" },
  } as unknown as ShareView;
  assert.equal(shareAppProviderRuntime(provider).quotaBlocked, true);
  const tone = modelHealthTone(share, undefined, "zh-CN");
  assert.equal(tone.label, "额度用完");
  assert.equal(modelHealthTitle(share, undefined, "en"), "This account has no credits left. It recovers on its own once credits are added.");
  for (const app of ["codex", "claude"]) {
    const other = modelHealthTone(share, undefined, "zh-CN", { app, name: "test", id: "other" });
    assert.doesNotMatch(other.label, /额度/);
  }
  provider.id = "other";
  assert.notEqual(modelHealthTone(share, undefined, "zh-CN").label, "额度用完");
});

test("Client console preserves only an explicit HTTP localhost ticket on the Router port", () => {
  const target = "http://nodeabc.localhost:18780/";
  const origin = "http://localhost:18780";
  assert.equal(clientTunnelDisplayUrl(target, origin), target);
  assert.equal(clientTunnelDisplayUrl("http://nodeabc.localhost", "http://localhost"), "http://nodeabc.localhost");
  for (const other of ["", "http://localhost", "https://localhost:18780", "http://router.example:18780"]) {
    assert.equal(clientTunnelDisplayUrl(target, other), "https://nodeabc.localhost:18780/");
  }
  assert.equal(clientTunnelDisplayUrl("http://nodeabc.localhost.example:18780", origin), "https://nodeabc.localhost.example:18780");
  assert.equal(clientTunnelDisplayUrl("http://nodeabc.example", "http://example"), "https://nodeabc.example");
  assert.equal(clientTunnelDisplayUrl("https://nodeabc.localhost:18780", origin), "https://nodeabc.localhost:18780");
});

const buddyQuota = JSON.parse(readFileSync(new URL("../../../tests/fixtures/buddy-quota-presentation-v1.json", import.meta.url), "utf8")) as NonNullable<ShareUpstreamProvider["quota"]>;

test("Buddy quota cards compact packages and use actual expiry without a line break", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-04T00:00:00Z"));
  for (const product of ["workbuddy_oauth", "codebuddy_oauth"]) {
    for (const app of ["claude", "codex", "gemini"]) {
      const runtime: ShareUpstreamProvider = { providerType: product, kind: "official_oauth", app, quota: structuredClone(buddyQuota) };
      const text = quotaSummary(runtime, "zh-CN");
      const credits = "已用 0.5/2000 credits";
      assert.equal(text, `${credits} · 最近到期 28d9h · 官方用量（账号）： 今日 0.45 · 本月 0.45 credits`);
      assert.doesNotMatch(text, /codebuddy package|%|采集|范围|7 日|周期结束|UTC|2026-|其他 share/);
      const english = quotaSummary(runtime, "en");
      assert.match(english, /^Used 0\.5\/2000 credits/);
      assert.match(english, /Official usage \(account\): today 0.45 · this month 0.45 credits/);
      assert.equal(english.split("\n").length, 1);
    }
  }
});

test("Buddy card identity preserves the Server account display name across app-provider projections", () => {
  for (const providerType of ["workbuddy_oauth", "codebuddy_oauth"]) {
    for (const app of ["claude", "codex", "gemini"]) {
      for (const accountLabel of ["中文昵称", "owner@example.com", "138****0000", `${providerType}-account-fixture`]) {
        const runtime = shareAppProviderRuntime({
          id: "buddy-provider", name: "WorkBuddy", kind: providerType, providerType, app,
          accountLabel, accountEmail: "legacy@example.com",
        });
        assert.equal(providerAccountIdentity(runtime), accountLabel);
        assert.equal(providerStatusIdentity(runtime), accountLabel);
        assert.equal(providerStatusIdentity({ ...runtime, providerName: "Renamed provider" }), accountLabel);
      }
    }
  }
});

test("Buddy cards with missing account labels never substitute provider names or legacy email", () => {
  for (const providerType of ["workbuddy_oauth", "codebuddy_oauth"]) {
    for (const accountLabel of [undefined, "", "   "]) {
      const runtime = { providerType, providerName: "WorkBuddy", accountLabel, accountEmail: "legacy@example.com" };
      assert.equal(providerAccountIdentity(runtime), "-");
      assert.equal(providerStatusIdentity(runtime), "-");
      assert.equal(providerStatusIdentity({ ...runtime, providerType: undefined, kind: providerType }), "-");
    }
  }
  assert.equal(providerStatusIdentity({ providerType: "codex_oauth", providerName: "OpenAI Official" }), "-");
  assert.equal(providerStatusIdentity({ providerType: "codex_oauth", providerName: "OpenAI Official" }, true), "OpenAI Official");
});

test("Buddy credits are unknown when incomplete, and explicit zero remains zero", () => {
  assert.equal(buddyOfficialUsageText(undefined, "en"), "");
  const incomplete = { ...buddyQuota.providerUsage!, usage7Days: undefined };
  assert.match(buddyOfficialUsageText(incomplete, "en"), /usage is temporarily unavailable/);
  assert.doesNotMatch(buddyOfficialUsageText(incomplete, "en"), /today 0.00/);
  const zero = { ...buddyQuota.providerUsage!, usageToday: 0, usage7Days: 0, usageThisMonth: 0, usageTotal: 0, requestCount: 0 };
  assert.match(buddyOfficialUsageText(zero, "en"), /today 0.00/);
  assert.match(buddyOfficialUsageText(zero, "en"), /this month 0.00 credits/);
  const old = { ...buddyQuota, providerUsage: undefined };
  assert.doesNotMatch(quotaSummary({ providerType: "workbuddy_oauth", quota: old }, "en"), /Official usage/);
});

test("Buddy package detail countdowns use expiry, never cycle reset", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-04T00:00:00Z"));
  const tier = { label: "package", used: 0.5, limit: 500, unit: "credits", utilization: 0.1, resetsAt: "2026-11-05T00:00:00Z", expiresAt: "2026-11-24T12:00:00Z" };
  assert.equal(formatCompactQuotaTier(tier, "en", 1, true), "package 0.5/500 credits 20d12h");
  for (const expiresAt of [undefined, "invalid", "2026-11-03T00:00:00Z"]) {
    assert.equal(formatCompactQuotaTier({ ...tier, expiresAt }, "en", 1, true), "package 0.5/500 credits");
  }
  assert.equal(formatCompactQuotaTier({ label: "1w", utilization: 1.4 }), "7d 1%");
});

test("Buddy package refresh failure keeps the independent official request ledger visible", () => {
  for (const providerType of ["workbuddy_oauth", "codebuddy_oauth"]) {
    const runtime = { providerType, quota: { ...buddyQuota, status: "failed" } };
    const text = quotaSummary(runtime, "en");
    assert.match(text, /Resource package data is unavailable/);
    assert.match(text, /today 0.45/);
    assert.doesNotMatch(text, /0.5\/500/);
    assert.match(quotaSummary(runtime, "zh-CN"), /资源包数据暂不可用/);
    assert.equal(quotaSummary({ ...runtime, providerType: "codex_oauth" }, "en"), "");
  }
});

function cursorApiKeyRuntime(
  overrides: Partial<ShareUpstreamProvider> = {},
): ShareUpstreamProvider {
  return {
    kind: "cursor_apikey",
    providerType: "cursor_apikey",
    providerName: "Cursor API Key",
    accountLabel: "owner@example.com",
    accountEmail: "owner@example.com",
    subscriptionLevel: "Cursor Pro+",
    ...overrides,
  };
}

test("Cursor API-key cards prefer the verified account and subscription", () => {
  const runtime = cursorApiKeyRuntime();

  assert.equal(providerAccountIdentity(runtime), "owner@example.com");
  assert.equal(providerAccountLevel(runtime), "Cursor Pro+");
  assert.equal(providerAccountTierLabel(runtime), "Cursor Pro+");
});

test("Cursor API-key cards use the account as the level when no plan is known", () => {
  const runtime = cursorApiKeyRuntime({ subscriptionLevel: undefined });

  assert.equal(providerAccountIdentity(runtime), "owner@example.com");
  assert.equal(providerAccountLevel(runtime), "owner@example.com");
  assert.equal(providerAccountTierLabel(runtime), "owner@example.com");
});

test("authorized legacy Cursor API-key views allow their provider-name fallback", () => {
  const runtime = cursorApiKeyRuntime({
    accountLabel: undefined,
    accountEmail: undefined,
    subscriptionLevel: undefined,
  });

  assert.equal(providerAccountIdentity(runtime), "-");
  assert.equal(providerAccountIdentity(runtime, true), "Cursor API Key");
  assert.equal(providerAccountLevel(runtime), "Cursor API Key");
  assert.equal(providerAccountTierLabel(runtime), "Cursor API Key");
});

test("Cursor account fields survive the app-provider runtime projection", () => {
  const runtime = shareAppProviderRuntime({
    id: "cursor-provider",
    name: "Cursor API Key",
    app: "codex",
    providerType: "cursor_apikey",
    accountLabel: "owner@example.com",
    accountEmail: "owner@example.com",
    subscriptionLevel: "Cursor Pro+",
  });

  assert.equal(providerAccountIdentity(runtime), "owner@example.com");
  assert.equal(providerAccountLevel(runtime), "Cursor Pro+");
});

test("Share logs show the requested and applied tiers only when they differ", () => {
  assert.equal(requestServiceTierLabel({
    clientServiceTier: "priority", serviceTierDecision: "server_disabled",
  }), "priority → standard");
  assert.equal(requestServiceTierLabel({
    clientServiceTier: "standard", effectiveServiceTier: " ", serviceTierDecision: "client_standard",
  }), "standard");
  assert.equal(requestServiceTierLabel({
    clientServiceTier: "standard", effectiveServiceTier: " PRIORITY ", serviceTierDecision: "forced_priority",
  }), "standard → priority");
  assert.equal(requestServiceTierLabel({ effectiveServiceTier: "priority" }), "priority");
  assert.equal(requestServiceTierLabel({ clientServiceTier: "priority" }), "priority");
  assert.equal(requestServiceTierLabel({ serviceTierDecision: "server_disabled" }), null);
  assert.equal(requestServiceTierLabel({}), null);
});

function performanceLog(overrides: Partial<ShareRequestLog> = {}): ShareRequestLog {
  return {
    requestId: "request-performance",
    model: "gpt-test",
    requestAgent: "codex",
    statusCode: 200,
    latencyMs: 1_000,
    firstTokenMs: 500,
    inputTokens: 100,
    outputTokens: 10,
    isStreaming: true,
    streamStatus: "completed",
    usageState: "observed",
    createdAt: 1,
    ...overrides,
  };
}

test("Share latency skips interrupted restarts without losing long or cancelled requests", () => {
  const restart = performanceLog({ statusCode: 0, usageState: "interrupted", latencyMs: 77_484_756 });
  const unknown = performanceLog({ latencyMs: 0 });
  const long = performanceLog({ latencyMs: 7_200_000 });
  const cancelled = performanceLog({ statusCode: 499, usageState: "interrupted", latencyMs: 500 });
  assert.equal(averageRecentLatencyMs([restart, unknown]), null);
  assert.equal(formatLatencySeconds(averageRecentLatencyMs([restart])), "—");
  assert.equal(averageRecentLatencyMs([restart, unknown, long, cancelled]), 3_600_250);
});

test("TPS spans the whole request, so a burst at the end does not inflate it", () => {
  const performance = recentSharePerformance([
    performanceLog({ latencyMs: 10_000, firstTokenMs: 9_999, outputTokens: 480 }),
  ]);

  assert.equal(performance.ttftSampleCount, 1);
  assert.equal(performance.tpsSampleCount, 1);
  assert.equal(performance.medianTps, 48);
});

test("TTFT and TPS are medians of their own valid samples", () => {
  const performance = recentSharePerformance([
    performanceLog({ firstTokenMs: 100, outputTokens: 10 }),
    performanceLog({ firstTokenMs: 200, outputTokens: 20 }),
    performanceLog({ firstTokenMs: 900, outputTokens: 900 }),
    performanceLog({ firstTokenMs: 400, usageState: "missing" }),
    performanceLog({ firstTokenMs: 50, streamStatus: "interrupted" }),
  ]);

  assert.deepEqual(performance, {
    medianTtftMs: 300,
    medianTps: 20,
    ttftSampleCount: 4,
    tpsSampleCount: 3,
  });
});

test("Share throughput sums its Apps, or shows the only one", () => {
  const share = { outputTps10mByApp: { codex: 136.7, claude: 4.25 } };

  assert.equal(shareOutputThroughput(share), "141 tok/s");
  assert.equal(shareOutputThroughput(share, "claude"), "4.3 tok/s");
  assert.equal(shareOutputThroughput(share, "gemini"), "0 tok/s");
  assert.equal(shareOutputThroughput({}), "0 tok/s");
});

test("share quota utilization is a 0-100 percent, so 1 stays 1%", () => {
  assert.equal(utilizationPercentForDisplay(1), 1);
  assert.equal(utilizationPercentForDisplay(55), 55);
  assert.equal(utilizationPercentForDisplay(100), 100);
  assert.equal(utilizationPercentForDisplay(1.4), 1);
  assert.equal(utilizationPercentForDisplay(0.1, 1), 0.1);
  assert.equal(formatCompactQuotaTier({ label: "1w", utilization: 1 }), "7d 1%");
  assert.equal(formatCompactQuotaTier({ label: "1w", utilization: 55 }), "7d 55%");
  assert.equal(formatCompactQuotaTier({ label: "1w", utilization: 100 }), "7d 100%");
});

test("ChatGPT provider cards keep a 1% weekly window instead of scaling it to 100%", () => {
  const now = Date.parse("2026-08-28T00:00:00.000Z");
  const originalNow = Date.now;
  Date.now = () => now;
  try {
    const runtime: ShareUpstreamProvider = {
      kind: "codex_oauth",
      app: "codex",
      providerName: "OpenAI Official",
      providerType: "codex_oauth",
      quota: {
        status: "ok",
        plan: "ChatGPT Pro 20x",
        subscriptionPeriodEnd: "2026-09-24T00:00:00.000Z",
        tiers: [{
          label: "1w",
          utilization: 1,
          resetsAt: "2026-09-03T12:00:00.000Z",
        }],
      },
    };
    const line = quotaSummary(runtime, "zh-CN");
    assert.match(line, /ChatGPT Pro 20x/);
    assert.match(line, /7d 1%/);
    assert.doesNotMatch(line, /7d 100%/);
    assert.equal(providerQuotaStatusLine(runtime, "zh-CN"), line);
  } finally {
    Date.now = originalNow;
  }
});

test("Devin Share cards show the plan period beside daily and weekly quota windows", (t) => {
  const now = Date.parse("2026-12-09T04:19:22Z");
  const clock = t.mock.method(Date, "now", () => now);
  const periodEnd = "2027-01-07T07:19:22Z";
  const runtime: ShareUpstreamProvider = {
    kind: "official_oauth",
    app: "codex",
    providerType: "devin_oauth",
    quota: {
      status: "ok",
      plan: "Pro",
      tiers: [
        { label: "daily", utilization: 0, resetsAt: "2026-12-09T08:00:00Z" },
        { label: "weekly", utilization: 0, resetsAt: "2026-12-13T08:00:00Z" },
      ],
    },
  };
  const previous = providerQuotaStatusLine(runtime, "en");
  assert.equal(previous, "Pro · daily 0% 3h40m · weekly 0% 4d3h");
  runtime.quota!.planPeriodEndAt = periodEnd;
  assert.equal(providerQuotaStatusLine(runtime, "en"), previous.replace("Pro", "Pro · expire in 29d3h"));

  clock.mock.mockImplementation(() => Date.parse(periodEnd) - 5 * 60 * 60 * 1000);
  assert.match(providerQuotaStatusLine(runtime, "en"), /^Pro · expire in 0d5h ·/);

  clock.mock.mockImplementation(() => Date.parse(periodEnd));
  assert.doesNotMatch(providerQuotaStatusLine(runtime, "en"), /expire in/);
  runtime.quota!.planPeriodEndAt = "invalid";
  assert.doesNotMatch(providerQuotaStatusLine(runtime, "en"), /expire in/);
});

test("Ollama display-only windows keep one-decimal percents without a second scale", () => {
  const line = quotaSummary({
    kind: "official_oauth",
    app: "codex",
    providerName: "Ollama Cloud",
    providerType: "ollama_cloud",
    quota: {
      status: "ok",
      plan: "free",
      tiers: [{ label: "weekly", utilization: 0.1 }],
    },
  }, "en");
  assert.match(line, /Weekly 0\.1%/);
});

test("Codex Banked Reset summary is read-only, localized, and suppresses unavailable evidence", () => {
  const originalNow = Date.now;
  Date.now = () => Date.parse("2026-08-28T00:00:00Z");
  try {
    const runtime: ShareUpstreamProvider = {
      app: "codex", providerType: "codex_oauth", kind: "official_oauth",
      quota: {
        status: "ok", plan: "ChatGPT Pro 20x", tiers: [],
        bankedReset: {
          availableCount: 3, detailsAvailable: true,
          expiresAt: ["2026-08-29T00:00:00Z", "2026-08-30T00:00:00Z", "2026-08-29T00:00:00Z", "2026-08-27T00:00:00Z"],
        },
      },
    };
    assert.match(quotaSummary(runtime, "zh-CN"), /Banked Reset 3 次 · 24h0m \/ 2d0h 后到期/);
    assert.match(quotaSummary(runtime, "en"), /Banked Reset 3 · 24h0m \/ 2d0h until expiry/);
    runtime.quota!.bankedReset!.detailsAvailable = false;
    assert.match(quotaSummary(runtime, "zh-CN"), /Banked Reset 3 次 · 明细暂不可用/);
    runtime.quota!.bankedReset!.detailsAvailable = true;
    runtime.quota!.bankedReset!.expiresAt = ["2026-08-27T00:00:00Z"];
    assert.match(quotaSummary(runtime, "zh-CN"), /Banked Reset 3 次$/);
    runtime.quota!.bankedReset!.availableCount = 0;
    assert.doesNotMatch(quotaSummary(runtime, "zh-CN"), /Banked Reset/);
    runtime.quota!.bankedReset!.availableCount = 3;
    runtime.providerType = "claude_oauth";
    assert.doesNotMatch(quotaSummary(runtime, "zh-CN"), /Banked Reset/);
  } finally {
    Date.now = originalNow;
  }
});

test("Claude quota summary keeps the scoped Fable weekly pool", () => {
  const line = quotaSummary(
    {
      kind: "official_oauth",
      app: "claude",
      providerName: "Claude Official",
      providerType: "claude_oauth",
      quota: {
        status: "ok",
        plan: "Claude Max 20x",
        tiers: [
          { label: "1w", utilization: 72 },
          {
            label: "Fable 7d",
            utilization: 100,
            scope: "model_family",
            capacityPool: "claude_fable_7d_oi",
            modelFamily: "claude-fable-5",
            relativeWeeklyCapacity: 0.5,
            source: "anthropic_usage_7d_oi",
          },
        ],
      },
    },
    "en",
  );
  assert.match(line, /Claude Max 20x/);
  assert.match(line, /7d 72%/);
  assert.match(line, /Fable 7d 100%/);
});

test("Claude quota summary labels an entitled but unobserved Fable pool", () => {
  const unobservedFable = {
    name: "seven_day_fable",
    label: "Fable 7d",
    scope: "model_family",
    capacityPool: "claude_fable_7d_oi",
    modelFamily: "claude-fable-5",
    relativeWeeklyCapacity: 0.5,
    source: "claude_subscription_plan",
    reason: "awaiting_upstream_observation",
  };
  const runtime: ShareUpstreamProvider = {
    kind: "official_oauth",
    app: "claude",
    providerName: "Claude Official",
    providerType: "claude_oauth",
    quota: {
      status: "ok",
      plan: "Claude Max 20x",
      tiers: [{ label: "1w", utilization: 72 }],
      unobservedTiers: [unobservedFable],
    },
  };

  assert.equal(formatUnobservedQuotaTier(unobservedFable, "en"), "Fable 7d awaiting observation");
  assert.equal(formatUnobservedQuotaTier(unobservedFable, "zh-CN"), "Fable 7d 待观测");
  assert.match(quotaSummary(runtime, "en"), /Fable 7d awaiting observation/);
  assert.doesNotMatch(quotaSummary(runtime, "en"), /Fable 7d 0%/);
});

test("observed Fable quota wins over a duplicate unobserved hint", () => {
  const line = quotaSummary({
    kind: "official_oauth",
    app: "claude",
    providerType: "claude_oauth",
    quota: {
      status: "ok",
      tiers: [{
        name: "upstream_fable_window",
        label: "Fable 7d",
        utilization: 41,
      }],
      unobservedTiers: [{
        name: "seven_day_fable",
        label: "Fable 7-Day",
        scope: "model_family",
        capacityPool: "claude_fable_7d_oi",
        modelFamily: "claude-fable-5",
        relativeWeeklyCapacity: 0.5,
        source: "claude_subscription_plan",
        reason: "awaiting_upstream_observation",
      }],
    },
  });

  assert.match(line, /Fable 7d 41%/);
  assert.doesNotMatch(line, /awaiting observation/);
});

test("Both Buddy products combine all active credits across every app", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const tiers = [
    buddyTier("CodeBuddy个人版拉新权益包", 1084.52, 1500, 25 * 24 + 4),
    buddyTier(checkinLabel, 0, 100, 27 * 24 + 20),
    buddyTier(checkinLabel, 0, 100, 28 * 24 + 20),
    buddyTier(checkinLabel, 0, 100, 29 * 24 + 20),
    buddyTier("CodeBuddy个人体验版", 500, 500, 23 * 24 + 11),
  ];
  const before = JSON.stringify(tiers);
  for (const providerType of ["workbuddy_oauth", "codebuddy_oauth"]) {
    for (const app of ["claude", "codex", "gemini"]) {
      const runtime = { providerType, app, quota: { ...structuredClone(buddyQuota), tiers,
        providerUsage: { ...buddyQuota.providerUsage!, usageToday: 1.67, usageThisMonth: 1584.45 } } };
      const details = providerQuotaDetails(runtime, "zh-CN");
      assert.equal(quotaSummary(runtime, "zh-CN"), "已用 1084.52/1800 credits · 最近到期 25d4h · 官方用量（账号）： 今日 1.67 · 本月 1584.45 credits");
      assert.match(details, /剩余 715.48 credits/);
      assert.equal(details.match(/最近到期/g)?.length, 1);
      assert.ok(details.includes(new Date(tiers[0].expiresAt).toLocaleString()));
      assert.doesNotMatch(details, /CodeBuddy|500\/500|周期重置|100 credits/);
      assert.match(quotaSummary(runtime, "en"), /^Used 1084\.52\/1800 credits/);
    }
  }
  assert.equal(JSON.stringify(tiers), before);
});

const checkinLabel = "CodeBuddy个人版国内运营裂变包";
function buddyTier(label: string, used = 0, limit = 100, hours = 24) {
  return { label, used, limit, unit: "credits", utilization: used / limit * 100,
    source: "codebuddy_billing_resource_v2", expiresAt: new Date(Date.now() + hours * 3600000).toISOString() };
}

test("WorkBuddy changes both totals and the only deadline at each exact expiry", (t) => {
  let now = Date.parse("2026-11-07T00:00:00Z");
  t.mock.method(Date, "now", () => now);
  const tiers = [
    { ...buddyTier("5h", 10, 50, 48), source: "codebuddy_billing_resource" },
    { ...buddyTier("Bonus Pack", 0.25, 100, 24), source: undefined, unit: " CREDIT ", resetsAt: "2026-11-07T01:00:00Z" },
    buddyTier("Spent", 100, 100, 2),
    buddyTier("Expired", 20, 50, 0),
    buddyTier("5h", 10, 50, 48),
  ];
  const runtime = { kind: "workbuddy_oauth", app: "claude", quota: { status: "ok", tiers } };
  const before = structuredClone(runtime);
  assert.equal(providerQuotaStatusLine(runtime, "zh-CN"), "已用 20.25/200 credits · 最近到期 1d0h");
  assert.equal(providerQuotaDetails(runtime, "zh-CN"),
    `已用 20.25/200 credits\n剩余 179.75 credits\n最近到期 ${new Date(tiers[1].expiresAt).toLocaleString()}`);
  assert.equal(providerQuotaExpiry(runtime), "1d0h");
  now = Date.parse(tiers[1].expiresAt);
  assert.equal(quotaSummary(runtime, "en"), "Used 20/100 credits · Next expiry 1d0h");
  assert.ok(providerQuotaDetails(runtime).includes(new Date(tiers[0].expiresAt).toLocaleString()));
  now = Date.parse(tiers[0].expiresAt);
  assert.equal(quotaSummary(runtime, "zh-CN"), "到期状态待刷新");
  assert.equal(providerQuotaExpiry(runtime), "-");
  assert.deepEqual(runtime, before);
});

for (const [providerType, product] of [["codebuddy_oauth", "CodeBuddy"], ["workbuddy_oauth", "WorkBuddy"]]) {
  test(`${product} never revives a spent package from a plan label, reset or official usage`, () => {
    const spent = { ...buddyTier("Spent", 500, 500), resetsAt: "2099-01-01T00:00:00Z" };
    const runtime = { providerType, subscriptionLevel: "Spent", quota: { ...buddyQuota, plan: "Spent", tiers: [spent] } };
    for (const line of [quotaSummary(runtime, "zh-CN"), providerQuotaDetails(runtime, "zh-CN")]) {
      assert.match(line, /^暂无可用积分/);
      assert.match(line, /今日 0.45/);
      assert.doesNotMatch(line, /到期|Spent|500|2099/);
    }
    assert.equal(providerQuotaExpiry(runtime), "-");
    assert.equal(providerQuotaStatusLine({ providerType, subscriptionLevel: "Spent" }), product);
    assert.equal(quotaSummary({ providerType, quota: { tiers: [] } }), "Credit balance unavailable");
    assert.equal(providerQuotaExpiry({ providerType, quota: { status: "failed", tiers: [buddyTier("Plan")] } }), "-");
  });
}

test("WorkBuddy isolates invalid values and never infers expiry from resets or rounded utilization", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const summary = (tiers: NonNullable<ShareUpstreamProvider["quota"]>["tiers"]) =>
    quotaSummary({ providerType: "workbuddy_oauth", quota: { tiers } }, "zh-CN");
  const unknown = { ...buddyTier("Bonus"), expiresAt: "invalid", resetsAt: "2026-11-07T01:00:00Z" };
  const valid = buddyTier("Plan", 10, 50, 48);
  assert.equal(summary([unknown]), "已用 0/100 credits · 到期时间未知");
  assert.equal(summary([unknown, valid]), "已用 10/150 credits · 最近已知到期 2d0h");
  assert.equal(summary([{ ...unknown, used: 100 }, valid]), "已用 10/50 credits · 最近到期 2d0h");
  assert.equal(summary([{ ...valid, used: 49.9999, utilization: 100 }]), "剩余 <0.01 credits · 最近到期 2d0h");
  assert.equal(summary([valid, { ...buddyTier("Other"), scope: "model_family" },
    { ...buddyTier("Unknown"), unit: "USD" }, buddyTier("Invalid", NaN), buddyTier("Overspent", 110)]),
    "已用 10/50 credits（部分数据） · 最近已知到期 2d0h");
  assert.equal(summary([buddyTier("a", 0, Number.MAX_VALUE), buddyTier("b", 0, Number.MAX_VALUE)]), "积分余额暂不可用");
});

test("CodeBuddy merging preserves duplicate batches and excludes invalid values and units", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const tiers = [buddyTier(checkinLabel, 12.34, 80, 48), buddyTier(checkinLabel, 1.11, 120), buddyTier(checkinLabel, 1.11, 120)];
  assert.equal(buddyQuotaPresentation(tiers, "zh-CN").text, "已用 14.56/320 credits · 最近到期 1d0h");
  const text = buddyQuotaPresentation([buddyTier(checkinLabel), { ...buddyTier(checkinLabel), unit: "USD" },
    { ...buddyTier(checkinLabel), used: NaN, utilization: 0.01 }], "zh-CN").text;
  assert.equal(text, "已用 0/100 credits（部分数据） · 最近已知到期 1d0h");
});

test("Buddy expiry uses remaining balances, not percentages or resets, and marks uncertainty", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const known = buddyTier(checkinLabel, 0, 100, 240);
  const unknown = { ...buddyTier(checkinLabel), expiresAt: undefined, resetsAt: new Date(Date.now() + 3600000).toISOString() };
  assert.equal(buddyQuotaPresentation([unknown], "zh-CN").text, "已用 0/100 credits · 到期时间未知");
  assert.match(buddyQuotaPresentation([known, unknown], "zh-CN").text, /最近已知到期 10d0h/);
  assert.match(buddyQuotaPresentation([known], "zh-CN", Date.now(), true).text, /最近已知到期/);
  assert.equal(buddyQuotaPresentation([buddyTier(checkinLabel, 100)], "zh-CN").text, "暂无可用积分");
  assert.match(buddyQuotaPresentation([{ ...known, used: 99.9999, utilization: 100 }], "zh-CN").text, /最近到期/);
  assert.match(buddyQuotaPresentation([{ ...known, expiresAt: "invalid" }], "zh-CN").text, /到期时间未知/);
  assert.doesNotMatch(buddyQuotaPresentation([unknown], "en").details, /Cycle resets:/);
});

test("Buddy exact expiry boundary drops expired credits from summaries and details", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const expired = buddyTier(checkinLabel, 20, 100, 0);
  const result = buddyQuotaPresentation([expired, buddyTier(checkinLabel)], "zh-CN");
  assert.equal(result.text, "已用 0/100 credits · 最近到期 1d0h");
  assert.doesNotMatch(result.details, /20\/100 credits/);
  assert.equal(buddyQuotaPresentation([expired], "zh-CN").text, "到期状态待刷新");
  assert.match(buddyQuotaPresentation([expired], "zh-CN", Date.now() - 1).text, /最近到期 1m/);
});

test("CodeBuddy credits do not depend on labels, alias recognition or the Claude window filter", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-11-07T00:00:00Z"));
  const tiers = [buddyTier("5h"), buddyTier("New Plan"), buddyTier("New Plan"),
    { ...buddyTier(""), source: undefined }, { ...buddyTier(checkinLabel), name: "premium" }];
  const runtime = { kind: "codebuddy_oauth", app: "claude", quota: { tiers } };
  assert.equal(providerQuotaStatusLine(runtime, "zh-CN"), "已用 0/500 credits · 最近到期 1d0h");
  assert.match(providerQuotaDetails(runtime, "en"), /Remaining 500 credits/);
  assert.doesNotMatch(providerQuotaDetails(runtime, "en"), /New Plan|5h|Check-in/);
});

const intlQuota = JSON.parse(readFileSync(new URL("../../../tests/fixtures/buddy-credit-boundary-v1.json", import.meta.url), "utf8")) as NonNullable<ShareUpstreamProvider["quota"]>;

test("CodeBuddy Intl shows the observed Beijing reset and keeps the long grant in details", (t) => {
  let now = Date.parse("2026-12-21T02:32:43Z");
  t.mock.method(Date, "now", () => now);
  for (const app of ["claude", "codex"]) {
    const runtime = { providerType: "codebuddy_oauth", app, quota: structuredClone(intlQuota) };
    const tier = runtime.quota.tiers![0];
    assert.equal(providerQuotaStatusLine(runtime, "zh-CN"), "已用 1.44/100 credits · 下次重置 10d13h");
    assert.match(providerQuotaDetails(runtime, "zh-CN"), /本期截至.*2026-12-31 23:59:59.*下次重置.*2027-01-01 00:00:00.*权益到期.*2035-02-04 17:36:55.*北京时间/);
    assert.equal(providerQuotaExpiry(runtime), "10d13h");
    tier.resetsAt = undefined;
    tier.buddyCreditBoundary!.kind = "estimated_reset";
    assert.match(quotaSummary(runtime, "en"), /Estimated reset 10d13h/);
    assert.match(providerQuotaDetails(runtime, "zh-CN"), /预计重置.*北京时间/);
    delete tier.buddyCreditBoundary;
    assert.match(quotaSummary(runtime, "zh-CN"), /最近到期 2967d7h/);
  }
  const runtime = { providerType: "codebuddy_oauth", quota: structuredClone(intlQuota) };
  now = Date.parse("2026-12-31T15:59:59Z");
  assert.match(quotaSummary(runtime, "zh-CN"), /下次重置 1m/);
  now += 1000;
  assert.equal(quotaSummary(runtime, "zh-CN"), "本期已结束，等待额度刷新");
  assert.doesNotMatch(quotaSummary(runtime, "zh-CN"), /最近到期|下次重置/);
  assert.equal(providerQuotaExpiry(runtime), "-");
  assert.deepEqual(runtime.quota, intlQuota);
  assert.match(providerQuotaDetails(runtime, "zh-CN"), /上次采集.*原定重置 2027-01-01 00:00:00/);
  assert.doesNotMatch(providerQuotaDetails(runtime, "zh-CN"), /下次重置/);
  const tier = runtime.quota.tiers![0];
  tier.resetsAt = undefined;
  tier.buddyCreditBoundary!.kind = "estimated_reset";
  assert.match(providerQuotaDetails(runtime, "zh-CN"), /原预计重置 2027-01-01 00:00:00/);
  assert.equal(providerQuotaExpiry(runtime), "-");

  runtime.quota.queriedAt = now;
  tier.used = 8.5;
  tier.resetsAt = "2027-01-31T15:59:59Z";
  tier.buddyCreditBoundary = { kind: "reset", at: "2027-01-31T16:00:00Z" };
  assert.equal(quotaSummary(runtime, "zh-CN"), "已用 8.5/100 credits · 下次重置 31d0h");
  assert.equal(providerQuotaExpiry(runtime), "31d0h");
  assert.doesNotMatch(providerQuotaDetails(runtime, "zh-CN"), /上次采集|等待额度刷新/);
});

test("CodeBuddy compares each grant with its own cycle and excludes spent or expired batches", (t) => {
  t.mock.method(Date, "now", () => Date.parse("2026-12-21T02:32:43Z"));
  const runtime = { providerType: "codebuddy_oauth", quota: structuredClone(intlQuota) };
  const tier = runtime.quota.tiers![0];
  const bonus = buddyTier("Bonus Pack", 0, 250, 24);
  runtime.quota.tiers!.push(bonus);
  assert.equal(quotaSummary(runtime, "zh-CN"), "已用 1.44/350 credits · 最近到期 1d0h");
  assert.equal(providerQuotaExpiry(runtime), "1d0h");
  bonus.expiresAt = tier.buddyCreditBoundary!.at;
  assert.match(quotaSummary(runtime, "en"), /Next expiry 10d13h/);
  bonus.used = 250;
  assert.match(quotaSummary(runtime, "en"), /Next reset 10d13h/);
  tier.expiresAt = undefined;
  assert.match(quotaSummary(runtime, "zh-CN"), /下次重置 10d13h/);
  bonus.used = 1;
  bonus.expiresAt = "invalid";
  assert.match(quotaSummary(runtime, "zh-CN"), /下次重置 10d13h.*部分数据/);
  tier.buddyCreditBoundary = { kind: "cycle_end", at: "2026-12-22T14:32:43Z" };
  tier.resetsAt = tier.buddyCreditBoundary.at;
  assert.match(quotaSummary(runtime, "zh-CN"), /本期结束 1d12h/);
  tier.used = tier.limit;
  assert.doesNotMatch(quotaSummary(runtime), /Cycle ends|Next reset/);
});

test("CodeBuddy Intl selects actual evidence before estimates and keeps other grants across a cycle", (t) => {
  let now = Date.parse("2026-12-21T02:32:43Z");
  t.mock.method(Date, "now", () => now);
  const runtime = { providerType: "codebuddy_oauth", quota: structuredClone(intlQuota) };
  const tiers = runtime.quota.tiers!;
  const monthly = tiers[0];
  const estimate = structuredClone(monthly);
  estimate.resetsAt = undefined;
  estimate.buddyCreditBoundary!.kind = "estimated_reset";
  tiers.unshift(estimate);
  assert.match(quotaSummary(runtime, "en"), /Next reset 10d13h/);
  monthly.expiresAt = monthly.buddyCreditBoundary!.at;
  assert.match(quotaSummary(runtime, "en"), /Next expiry 10d13h/);
  monthly.expiresAt = "2026-12-22T02:32:43Z";
  assert.match(quotaSummary(runtime, "en"), /Next expiry 1d0h/);
  now = Date.parse(monthly.expiresAt);
  assert.equal(quotaSummary(runtime, "en"), "Used 1.44/100 credits · Estimated reset 9d13h");
  tiers.push(buddyTier("Bonus", 1, 250, 24 * 13));
  now = Date.parse(estimate.buddyCreditBoundary!.at);
  assert.equal(quotaSummary(runtime, "zh-CN"), "已用 1/250 credits（部分数据） · 最近已知到期 3d10h · 本期已结束，等待额度刷新");
  assert.equal(providerQuotaExpiry(runtime), "3d10h");
});

test("Claude reset opportunities follow the existing subscription windows on the first line", () => {
  const now = Date.parse("2026-12-24T00:00:00Z");
  const expiry = Date.parse("2026-12-25T07:59:00Z");
  const runtime: ShareUpstreamProvider = {
    app: "claude", providerType: "claude_oauth", kind: "official_oauth",
    quota: { status: "ok", plan: "Claude Pro", tiers: [{label:"5h",utilization:0}, {label:"7d",utilization:99}] },
  };
  const line = () => providerQuotaStatusLine(runtime, "zh-CN", now);
  const original = line();
  assert.match(original, /Claude Pro · 5h 0% · 7d 99%/);
  runtime.quota!.claudeLimitResets = [
    {kind:"other", remaining:1, state:"blocked", freshUntilMs:now+1000, expiresAtMs:expiry},
  ];
  const grants = runtime.quota!.claudeLimitResets;
  assert.equal(line(), original + " · Limit Reset 1 次 · 1d7h 后到期");
  runtime.quota!.status = "failed";
  assert.equal(line(), "Limit Reset 1 次 · 1d7h 后到期");
  runtime.quota!.status = "ok";
  assert.match(providerQuotaStatusLine(runtime, "en", now+1000), /Limit Reset 1 · 1d7h until expiry · cached/);
  assert.equal(providerQuotaStatusLine(runtime,"zh-CN",expiry),original);
  grants[0].remaining = 0;
  assert.equal(line(),original);
  grants[0].remaining = 1;
  grants.push({ ...grants[0], state: "ready", remaining: 2 },
    { ...grants[0], state: "needsLimit", expiresAtMs: now + 5400000 });
  assert.equal(line(), original + " · Limit Reset 4 次 · 1h30m / 1d7h 后到期");
  runtime.providerType = "codex_oauth";
  assert.doesNotMatch(line(), /Limit Reset/);
});
