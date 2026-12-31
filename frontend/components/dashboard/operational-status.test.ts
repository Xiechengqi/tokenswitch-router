import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import {
  clientOfflineDeadline,
  OperationalDiagnosis,
  operationalImpactLabel,
  operationalReasonLabel,
  shareOperationalSummary,
  shareServiceReadiness,
  summarizeShareAvailability,
} from "@/components/dashboard/operational-status";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { messages, type MessageKey } from "@/lib/i18n-all";
import type { DashboardClient, OperationalSummary, ShareView } from "@/lib/types";

test("offline deadlines distinguish stopping orders from removing a Client", () => {
  const at = "2026-12-24T04:30:56Z";
  const client: DashboardClient = {
    installation: {
      id: "shadow", platform: "linux", appVersion: "1", marketListed: true,
      createdAt: "2026-12-16T11:13:40Z", lastSeenAt: "2026-12-23T22:30:56Z",
    },
    operationalSummary: { state: "offline", additionalReasonCount: 0 },
    removalAt: at,
  };
  // Older snapshots may have no unlisting deadline. A listed Client must
  // never fall back to advertising removal, even if it has a stale timestamp.
  assert.equal(clientOfflineDeadline(client), undefined);
  client.marketUnlistAt = at;
  assert.deepEqual(clientOfflineDeadline(client, Date.parse(at) - 1), { at, due: false, label: "dashboard.marketUnlistAt" });
  assert.deepEqual(clientOfflineDeadline(client, Date.parse(at)), { at, due: true, label: "dashboard.marketUnlistAt" });
  client.installation.marketListed = false;
  assert.deepEqual(clientOfflineDeadline(client, Date.parse(at) + 1), { at, due: true, label: "dashboard.removalAt" });
  delete client.removalAt;
  assert.equal(clientOfflineDeadline(client), undefined);
  client.installation.marketListed = true;
  client.operationalSummary = { state: "online", additionalReasonCount: 0 };
  assert.equal(clientOfflineDeadline(client), undefined);
});

test("an offline route without a deadline shows neither a countdown nor a relisting hint", () => {
  const summary: OperationalSummary = {
    state: "offline",
    primaryReason: { code: "route_offline", severity: "critical" },
    additionalReasonCount: 0,
  };
  const now = "2026-12-24T04:30:56Z";
  for (const marketListed of [true, false]) {
    const deadline = clientOfflineDeadline({
      installation: {
        id: "shadow", platform: "linux", appVersion: "1", marketListed,
        createdAt: "2026-12-16T11:13:40Z", lastSeenAt: now,
      },
      operationalSummary: summary,
    }, Date.parse(now));
    assert.equal(deadline, undefined);
    const html = renderToStaticMarkup(createElement(LocaleProvider, {
      children: createElement(OperationalDiagnosis, { summary, kind: "client", deadline }),
    }));
    assert.ok(html.includes(messages.en["dashboard.reason.routeOffline"]));
    assert.ok(!html.includes(messages.en["dashboard.marketUnlistHint"]));
  }
});

function share(overrides: Partial<ShareView> = {}): ShareView {
  return {
    shareId: "share-1",
    capacityPoolId: "share-1",
    shareName: "Share 1",
    freeAccess: false,
    subdomain: "share-1",
    appType: "codex",
    tokenLimit: 1_000,
    parallelLimit: 3,
    tokensUsed: 0,
    requestsCount: 0,
    shareStatus: "active",
    createdAt: "2026-08-20T00:00:00Z",
    expiresAt: "2026-08-25T00:00:00Z",
    isOnline: true,
    routeState: "active",
    activeRequests: 0,
    onlineRate24h: 100,
    ...overrides,
  };
}

test("service-ready advisory Shares remain available and still count as warnings", () => {
  const summary = summarizeShareAvailability([
    share({
      operationalSummary: {
        state: "degraded",
        primaryReason: { code: "expires_soon", severity: "warning" },
        additionalReasonCount: 1,
      },
      serviceReadiness: {
        ready: true,
        additionalBlockerCount: 0,
      },
    }),
  ]);

  assert.equal(summary.enabledCount, 1);
  assert.equal(summary.availableCount, 1);
  assert.equal(summary.degradedCount, 1);
  assert.equal(summary.issueCount, 0);
});

test("an authoritative blocker excludes a degraded Share from availability", () => {
  const summary = summarizeShareAvailability([
    share({
      operationalSummary: {
        state: "degraded",
        primaryReason: { code: "expires_soon", severity: "warning" },
        additionalReasonCount: 1,
      },
      serviceReadiness: {
        ready: false,
        primaryBlocker: { code: "provider_unavailable", severity: "critical" },
        additionalBlockerCount: 0,
      },
    }),
  ]);

  assert.equal(summary.availableCount, 0);
  assert.equal(summary.degradedCount, 1);
  assert.equal(summary.issueCount, 1);
});

test("paused Shares do not become the availability denominator", () => {
  const summary = summarizeShareAvailability([
    share({
      shareStatus: "paused",
      isOnline: false,
      routeState: "offline",
      operationalSummary: { state: "disabled", additionalReasonCount: 0 },
      serviceReadiness: { ready: false, additionalBlockerCount: 0 },
    }),
  ]);

  assert.equal(summary.enabledCount, 0);
  assert.equal(summary.availableCount, 0);
  assert.equal(summary.issueCount, 0);
});

test("unreadable settings count as unavailable and degraded while paused Shares stay disabled", () => {
  const unavailable = share({ shareStatus: "unavailable", isOnline: false });
  const paused = share({ shareId: "paused", shareStatus: "paused", isOnline: false });
  const summary = shareOperationalSummary(unavailable);
  const disabled = shareOperationalSummary(paused);
  assert.equal(summary.state, "degraded");
  assert.equal(summary.primaryReason?.code, "settings_unreadable");
  assert.equal(summary.primaryReason?.severity, "critical");
  assert.equal(shareServiceReadiness(unavailable).ready, false);
  assert.equal(shareServiceReadiness(unavailable).primaryBlocker?.code, "settings_unreadable");
  assert.equal(disabled.state, "disabled");
  assert.equal(disabled.primaryReason?.code, "manually_disabled");

  for (const [locale, reason, impact, pausedReason] of [
    ["zh-CN", "暂时不可用", "部分设置读取失败，请求可能失败。", "已主动停用"],
    ["en", "Temporarily unavailable", "Some settings could not be read. Requests may fail.", "Disabled intentionally"],
  ] as const) {
    const t = (key: MessageKey) => messages[locale][key];
    assert.equal(operationalReasonLabel(summary.primaryReason, t), reason);
    assert.equal(operationalImpactLabel("share", summary.primaryReason, t), impact);
    assert.equal(operationalReasonLabel(disabled.primaryReason, t), pausedReason);
  }

  const counts = summarizeShareAvailability([unavailable, paused]);
  assert.equal(counts.enabledCount, 1);
  assert.equal(counts.availableCount, 0);
  assert.equal(counts.issueCount, 1);
  assert.equal(counts.degradedCount, 1);
});

test("legacy responses retain the previous strict operational-state fallback", () => {
  const summary = summarizeShareAvailability([
    share({ shareId: "online", operationalSummary: { state: "online", additionalReasonCount: 0 } }),
    share({ shareId: "degraded", operationalSummary: { state: "degraded", additionalReasonCount: 0 } }),
  ]);

  assert.equal(summary.enabledCount, 2);
  assert.equal(summary.availableCount, 1);
  assert.equal(summary.degradedCount, 1);
  assert.equal(summary.issueCount, 1);
});
