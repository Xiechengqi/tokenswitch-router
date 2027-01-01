import "@/lib/heroui-test-stub";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { LocaleProvider } from "@/components/i18n/locale-provider";
import { ClientProvidersPanel, ShareProvidersPanel } from "./share-providers-panel";
import { shareAccountPresentation } from "./share-account-presentation";
import { ShareAccountForecast, ShareProviderStatusPanel } from "./share-provider-status-panel";
import { modelRoutingShareAccountView } from "@/lib/model-routing";
import { ShareStatusBadge } from "./drawer-panels";
import { OwnedShareOptionIdentity } from "./share-market/market-share-identity";
import { messages } from "@/lib/i18n-all";
import type { ShareMarketOwnedShare, ShareView, UserModelRoutingShare } from "@/lib/types";

test("masked routing identity is identical in account text and native tooltip", () => {
  const share: UserModelRoutingShare = {
    shareId: "fixture", shareName: "Fixture", subdomain: "fixture", directApiUrl: "https://fixture.test",
    access: "shared", freeAccess: false, apps: ["codex"], isOnline: true,
    appCapabilities: [{ app: "codex", kind: "codex_oauth", accountLabel: "a***e@example.test" }],
  };
  const view = modelRoutingShareAccountView(share, "codex", "en", {passthrough: "Passthrough", unavailable: "Unavailable"});
  const html = renderToStaticMarkup(<ShareProviderStatusPanel view={view} />);
  assert.match(html, /title="a\*\*\*e@example\.test"[^>]*>a\*\*\*e@example\.test</);
  assert.doesNotMatch(html, /alice@example\.test/);
  const missing = modelRoutingShareAccountView({...share, appCapabilities: [{ app: "codex", kind: "codex_oauth", providerName: "legacy-private-account" }]}, "codex", "en", {passthrough: "Passthrough", unavailable: "Unavailable"});
  assert.equal(missing.identityLine, "-", "unauthorized views cannot recover an identity through a display-name fallback");
});

function source(shareId: string, owner: boolean, revealAccount = owner): ShareView {
  return {
    shareId, capacityPoolId: `pool-${shareId}`, shareName: shareId, subdomain: shareId,
    freeAccess: false, canManage: owner, canViewAccountIdentity: revealAccount, appType: "codex", support: { codex: true },
    tokenLimit: 0, parallelLimit: 1, tokensUsed: 0, requestsCount: 0,
    shareStatus: "active", createdAt: "2026-11-15T00:00:00Z", expiresAt: "2027-11-15T00:00:00Z",
    isOnline: true, routeState: "active", activeRequests: 0, onlineRate24h: 100,
    bindings: { codex: `provider-${shareId}` },
    appProviders: { codex: [{ id: `provider-${shareId}`, app: "codex", name: "Cursor", kind: "cursor_oauth", bundleId: "same-bundle" }] },
    appRuntimes: { cursor: { kind: "cursor_oauth", accountLabel: revealAccount ? `${shareId}-account@example.test` : "m***d@example.test" } },
  };
}

test("Client provider groups keep each Share's identity scope and standalone runtime", () => {
  const owner = source("owner", true);
  const shared = source("shared", false);
  for (const shares of [[owner, shared], [shared, owner]]) {
    const html = renderToStaticMarkup(<LocaleProvider><ClientProvidersPanel shares={shares} /></LocaleProvider>);
    assert.equal(html.match(/owner-account@example\.test/g)?.length, 2, "only its owner's panel text and title may contain the full account");
    assert.equal(html.match(/m\*\*\*d@example\.test/g)?.length, 2, "the non-owner panel keeps its own masked runtime");
  }
  const sharedOnly = renderToStaticMarkup(<LocaleProvider><ShareProvidersPanel share={shared} /></LocaleProvider>);
  assert.doesNotMatch(sharedOnly, /owner-account@example\.test/);
  assert.match(sharedOnly, /m\*\*\*d@example\.test/);
});

test("authorized shared and free account panels stay separate from masked panels in either order", () => {
  for (const freeAccess of [false, true]) {
    const authorized = { ...source("authorized", false, true), freeAccess };
    const masked = source("anonymous", false, false);
    for (const shares of [[authorized, masked], [masked, authorized]]) {
      const html = renderToStaticMarkup(<LocaleProvider><ClientProvidersPanel shares={shares} /></LocaleProvider>);
      assert.equal(html.match(/authorized-account@example\.test/g)?.length, 2);
      assert.equal(html.match(/m\*\*\*d@example\.test/g)?.length, 2);
    }
    const html = renderToStaticMarkup(<LocaleProvider><ShareProvidersPanel share={authorized} /></LocaleProvider>);
    assert.equal(html.match(/authorized-account@example\.test/g)?.length, 2, "shared users do not need management permission to see text and tooltip");
  }
});

test("routing display follows the server account permission independently of access role", () => {
  for (const access of ["shared", "free"]) {
    const share: UserModelRoutingShare = {
      shareId: "authorized", shareName: "Authorized", subdomain: "authorized", directApiUrl: "https://fixture.test",
      access, freeAccess: access === "free", canViewAccountIdentity: true, apps: ["codex"], isOnline: true,
      appCapabilities: [{ app: "codex", kind: "codex_oauth", accountLabel: "邵义强" }],
    };
    const labels = { passthrough: "Passthrough", unavailable: "Unavailable" };
    const view = modelRoutingShareAccountView(share, "codex", "en", labels);
    const html = renderToStaticMarkup(<ShareProviderStatusPanel view={view} />);
    assert.match(html, /title="邵义强"[^>]*>邵义强</);
    const legacy = { ...share, appCapabilities: [{ app: "codex", kind: "codex_oauth", providerName: "Legacy account" }] };
    assert.equal(modelRoutingShareAccountView(legacy, "codex", "en", labels).identityLine, "Legacy account");
    assert.equal(modelRoutingShareAccountView({ ...legacy, access: "owner", canViewAccountIdentity: false }, "codex", "en", labels).identityLine, "-", "an explicit permission overrides legacy owner fallbacks");
  }
});

test("Claude reset details wrap on the account line without moving into the identity line", () => {
  const view = shareAccountPresentation({
    app: "claude", providerType: "claude_oauth", kind: "official_oauth",
    quota: { status: "ok", plan: "Claude Pro", tiers: [{label: "7d", utilization: 99}],
      claudeLimitResets: [{ kind: "full", remaining: 1, state: "ready", freshUntilMs: Date.now()+60000 }] },
  }, "zh-CN");
  assert.equal(view.primaryLine, "Claude Pro · 7d 99% · Limit Reset 1 次");
  assert.doesNotMatch(view.identityLine, /reset/);
  const html = renderToStaticMarkup(<ShareProviderStatusPanel view={{...view, modelsLine: "-", toneClassName: ""}} wrapPrimaryLine />);
  assert.doesNotMatch(html, /line-clamp-2/);
  assert.match(html, /Limit Reset 1 次/);
});

test("unavailable Shares use the localized status in the dashboard and picker", () => {
  const share = { shareName: "Sample", shareStatus: "unavailable" };
  for (const [locale, status] of [["en", "Unavailable"], ["zh-CN", "暂时不可用"]] as const) {
    const html = renderToStaticMarkup(
      <ShareStatusBadge share={share as ShareView} t={(key) => messages[locale][key]} />,
    );
    assert.ok(html.includes(status));
    assert.equal(messages[locale]["shareMarket.shareStatus.unavailable"], status);
  }
  const picker = renderToStaticMarkup(
    <LocaleProvider><OwnedShareOptionIdentity share={share as ShareMarketOwnedShare} /></LocaleProvider>,
  );
  assert.match(picker, /Unavailable/);
});

test("a Share shows only a supplied forecast and only an editor can adjust limits", () => {
  const now = Date.now();
  const share = source("demo", true);
  for (const locale of ["en", "zh-CN"]) {
    const zh = locale === "zh-CN";
    const render = (value: ShareView) => renderToStaticMarkup(
      <ShareAccountForecast share={value} locale={locale} onEdit={() => assert.fail()} />,
    );
    assert.equal(render(share), "");
    const accountForecasts: ShareView["accountForecasts"] = [{ apps: ["codex"], window: "seven_day",
      observedMs: now, usedPercent: 65, runsOutMs: now + 86400000, resetsAtMs: now + 5 * 86400000 }];
    const owner = render({ ...share, accountForecasts });
    assert.ok(owner.includes(zh ? "平均速度" : "recent average"));
    assert.ok(owner.includes(zh ? "调整每人的限额" : "Adjust per-user limits"));
    assert.ok(owner.includes("focusId=demo"));
    assert.doesNotMatch(render({ ...share, accountForecasts, canEditSettings: false }), /href=/);
    accountForecasts[0] = { ...accountForecasts[0], usedPercent: 100, runsOutMs: null };
    const admin = render({ ...share, accountForecasts, canManage: false });
    assert.ok(admin.includes(zh ? "本周额度已用完" : "weekly quota is used up"));
    assert.doesNotMatch(admin, /href=/);
  }
});
