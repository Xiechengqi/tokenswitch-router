import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { messages, type AppLocale, type MessageKey } from "@/lib/i18n-all";
import type { UserModelRoutingShare } from "@/lib/types";
import { RoutingShareLine, RoutingShareSummary } from "./model-hub-share-summary";

// Static markup only: no browser, screenshots, layout engine or UI automation.
function translator(locale: AppLocale) {
  return (key: MessageKey, params?: Record<string, string | number>) =>
    Object.entries(params || {}).reduce((text, [name, value]) => text.replaceAll(`{${name}}`, String(value)), messages[locale][key]);
}
const now = Math.floor(Date.now() / 1000);
const share: UserModelRoutingShare = {
  shareId: "fixture", shareName: "Fixture", subdomain: "fixture-subdomain", directApiUrl: "https://fixture.example.test", access: "shared", freeAccess: false, isOnline: true, apps: ["codex", "claude"],
  appCapabilities: [
    { app: "codex", kind: "official_oauth", providerName: "OpenAI", accountEmail: "p***t@example.test", modelPolicy: { mode: "single", upstreamModel: "test-model" }, healthFingerprint: "current", liveModelHealthStatus: { state: "healthy", appType: "codex", healthFingerprint: "current", checkedAt: now - 5, staleAt: now + 3900, reasonCode: "probe_success", recentResults: [], source: "periodic" } },
    { app: "claude", kind: "claude_oauth", accountEmail: "o***l@example.test" },
  ],
};

test("without a fixed model, long details can use a full line and truncate independently", () => {
  const details = "Provider".repeat(32);
  const html = renderToStaticMarkup(<RoutingShareLine account="StudioUser" details={details} />);
  assert.doesNotMatch(html, /flex|max-w-2\/3/);
  assert.ok(html.includes(`inline-block max-w-full truncate align-bottom">${details}</span>`));
  assert.equal(html.replace(/<[^>]+>/g, ""), `StudioUser · ${details}`);
});

for (const locale of ["en", "zh-CN"] as const) {
  const t = translator(locale);
  test(`${locale}: summary shows the masked account before provider and model and keeps it in the tooltip`, () => {
    const props = { share, shareId: share.shareId, app: "codex" as const, locale, t };
    const html = renderToStaticMarkup(<RoutingShareSummary {...props} />);
    assert.match(html, /fixture-subdomain/);
    assert.ok(html.replace(/<[^>]+>/g, "").includes("p***t@example.test · OpenAI · test-model"));
    assert.match(html, /model-route-dot[^"]*bg-emerald-500[^"]*model-route-dot-live/);
    assert.ok(html.includes(t("common.online")));
    assert.match(html, /title="[^"]*p\*\*\*t@example\.test/);
    assert.doesNotMatch(html, /protocol-account@example.test|other-protocol@example.test|o\*\*\*l@example.test|bg-emerald-50(?!0)|<div|<button|<details|<input|<a /);
    const revoked = renderToStaticMarkup(<RoutingShareSummary {...props} share={undefined} />);
    assert.ok(revoked.includes(t("modelHub.targetUnavailable")));
    assert.match(revoked, />fixture</, "a missing target still shows its id so it can be removed");
    assert.doesNotMatch(revoked, /p\*\*\*t@example.test|fixture-subdomain/);
    const offline = renderToStaticMarkup(<RoutingShareSummary {...props} share={{ ...share, isOnline: false }} />);
    assert.ok(offline.includes(t("common.offline")));
    assert.doesNotMatch(offline, /model-route-dot-live|bg-emerald-500/);
  });

  test(`${locale}: API keys, duplicate names and missing providers add no account text`, () => {
    const render = (appCapabilities: UserModelRoutingShare["appCapabilities"]) => renderToStaticMarkup(
      <RoutingShareSummary share={{ ...share, appCapabilities }} shareId={share.shareId} app="codex" locale={locale} t={t} />);
    const api = render([{ app: "codex", kind: "openai_apikey", apiUrl: "https://api.example.test/v1", providerName: "Custom API", accountEmail: "hidden@example.test" }]);
    assert.match(api, />Custom API</);
    assert.doesNotMatch(api, /hidden@example\.test|>-</);
    const duplicate = render([{ ...share.appCapabilities![0], accountLabel: "OpenAI" }]).replace(/<[^>]+>/g, "");
    assert.equal(duplicate.match(/OpenAI/g)?.length, 1);
    assert.ok(duplicate.includes("OpenAI · test-model"));
    assert.ok(!render([]).replace(/<[^>]+>/g, "").includes(t("dashboard.providerUnavailable")));
  });

  test(`${locale}: all protocol summaries keep the observed-protocol attribution in the tooltip`, () => {
    const source = { ...share, liveModelHealthStatus: share.appCapabilities![0].liveModelHealthStatus };
    const html = renderToStaticMarkup(<RoutingShareSummary share={source} shareId={share.shareId} app="claude" locale={locale} t={t} />);
    assert.match(html, /bg-emerald-500/);
    assert.match(html, /title="[^"]*o\*\*\*l@example.test/);
    assert.match(html, />o\*\*\*l@example\.test</);
    assert.doesNotMatch(html, /p\*\*\*t@example.test|other-protocol@example.test/);
    assert.match(html, /title="[^"]*Share · /);
    assert.match(html, /title="[^"]*codex/);
  });
}
