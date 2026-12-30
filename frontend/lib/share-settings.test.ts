import assert from "node:assert/strict";
import test from "node:test";

import {
  changedUserGrants,
  buildOrdinaryUserGrantsPatch,
  buildShareSettingsPatch,
  draftFromShare,
  isPermanentUserPolicyExpiry,
  isRevokedRouterShareMarketGrant,
  isRouterShareMarketManagedGrant,
  ordinaryShareUserGrant,
  routerShareMarketManagedEmails,
} from "./share-settings";
import { shareEnabledApps, shareProviderSupportedApps } from "./share-app";
import { rebaseShareDraft, sameAccountWindow } from "./share-settings-retry";
import type { AccountQuotaCycle, ShareAppProvider, ShareUserGrant, ShareView } from "./types";

function grant(
  email: string,
  overrides: Partial<ShareUserGrant> = {},
): ShareUserGrant {
  return {
    email,
    role: "shareto",
    active: true,
    policy: { tokenPeriod: "lifetime" },
    ...overrides,
  };
}

test("saving unrelated settings preserves paused supply and explicit renewal is an incremental edit", () => {
  const email = "token@example.com";
  const previous = grant(email, { role: "token_market_paused", revision: 7 });
  const base = { [email]: previous };
  assert.deepEqual(changedUserGrants(base, base, true), {});
  const next = ordinaryShareUserGrant(email, "owner@example.com", previous, previous.policy);
  assert.equal(next.role, "token_market_paused");
  next.role = "token_market";
  const edit = changedUserGrants({[email]:next}, base, true);
  assert.deepEqual(JSON.parse(JSON.stringify(edit)), { [email]: {expectedRevision:7, policy:{tokenPeriod:"lifetime"}} });
  assert.deepEqual(changedUserGrants({}, base, true), { [email]: {expectedRevision:7, policy:null} });
});

test("active Share Market grants stay read-only", () => {
  const active = grant("renter@example.com", { manager: "routerShareMarket" });
  assert.equal(isRouterShareMarketManagedGrant(active), true);
});

test("revoked Share Market tombstones are not treated as managed users", () => {
  const tombstone = grant("renter@example.com", {
    active: false,
    manager: "routerShareMarket",
    entitlementId: "entitlement-revoked",
  });
  assert.equal(isRouterShareMarketManagedGrant(tombstone), false);
});

test("legacy permanent owner expiry sentinel is treated as unlimited", () => {
  assert.equal(isPermanentUserPolicyExpiry(Date.parse("2099-12-31T23:59:59Z")), true);
  assert.equal(isPermanentUserPolicyExpiry(Date.parse("2027-01-01T00:00:00Z")), false);
  assert.equal(isPermanentUserPolicyExpiry(undefined), false);
});

test("routerShareMarketManagedEmails excludes inactive tombstones", () => {
  const emails = routerShareMarketManagedEmails({
    "owner@example.com": grant("owner@example.com", {
      role: "owner",
      manager: "owner",
    }),
    "active@example.com": grant("active@example.com", {
      manager: "routerShareMarket",
    }),
    "revoked@example.com": grant("revoked@example.com", {
      active: false,
      manager: "routerShareMarket",
      entitlementId: "entitlement-revoked",
    }),
  });
  assert.deepEqual([...emails].sort(), ["active@example.com"]);
});

test("ordinaryShareUserGrant strips market identity from a tombstone", () => {
  const tombstone = grant("renter@example.com", {
    active: false,
    manager: "routerShareMarket",
    entitlementId: "entitlement-revoked",
    revokedAtMs: 1,
    policy: { tokenPeriod: "lifetime", tokenLimit: 500 },
  });
  assert.equal(isRevokedRouterShareMarketGrant(tombstone), true);
  const next = ordinaryShareUserGrant(
    "renter@example.com",
    "owner@example.com",
    tombstone,
    { tokenPeriod: "lifetime", tokenLimit: 800 },
  );
  assert.equal(next.active, true);
  assert.equal(next.role, "shareto");
  assert.equal(next.manager, "manual");
  assert.equal(next.entitlementId, undefined);
  assert.equal(next.revokedAtMs, undefined);
  assert.equal(next.policy.tokenLimit, 800);
});

function shareView(userGrants: Record<string, ShareUserGrant>): ShareView {
  return {
    shareId: "share-jobmarsh",
    capacityPoolId: "pool-1",
    shareName: "jobmarsh",
    ownerEmail: "owner@example.com",
    freeAccess: false,
    subdomain: "jobmarsh--example",
    appType: "claude",
    bindings: { claude: "provider-claude" },
    tokenLimit: -1,
    parallelLimit: -1,
    tokensUsed: 0,
    requestsCount: 0,
    shareStatus: "active",
    createdAt: "2026-08-25T00:00:00Z",
    expiresAt: "2099-12-31T23:59:59Z",
    isOnline: true,
    routeState: "active",
    activeRequests: 0,
    onlineRate24h: 1,
    userGrants,
  };
}

test("buildOrdinaryUserGrantsPatch keeps active market grants and drops tombstones", () => {
  const patch = buildOrdinaryUserGrantsPatch(
    {
      "owner@example.com": grant("owner@example.com", {
        role: "owner",
        manager: "owner",
      }),
      "active@example.com": grant("active@example.com", {
        manager: "routerShareMarket",
        entitlementId: "entitlement-active",
      }),
      "revoked@example.com": grant("revoked@example.com", {
        active: false,
        manager: "routerShareMarket",
        entitlementId: "entitlement-revoked",
      }),
    },
    "owner@example.com",
    { tokenPeriod: "lifetime" },
  );
  assert.equal(patch["active@example.com"]?.manager, "routerShareMarket");
  assert.equal(patch["revoked@example.com"], undefined);
  assert.equal(patch["owner@example.com"]?.manager, "owner");
});

test("share-page patch writes a manual shareto over a revoked market tombstone", () => {
  const share = shareView({
    "owner@example.com": grant("owner@example.com", {
      role: "owner",
      manager: "owner",
    }),
    "renter@example.com": grant("renter@example.com", {
      active: false,
      manager: "routerShareMarket",
      entitlementId: "entitlement-revoked",
      revokedAtMs: 1,
    }),
  });
  const draft = draftFromShare(share);
  draft.userGrants["renter@example.com"] = ordinaryShareUserGrant(
    "renter@example.com",
    "owner@example.com",
    draft.userGrants["renter@example.com"],
    { tokenPeriod: "lifetime", tokenLimit: 800 },
  );
  const patch = buildShareSettingsPatch(draft, share);
  const restored = patch.userGrantEdits?.["renter@example.com"];
  assert.equal(patch.userGrants, undefined);
  assert.equal(restored?.expectedRevision, 0);
  assert.equal(restored?.policy?.tokenLimit, 800);
});

test("independent Share page sends explicit calibration separately from policy edits", () => {
  const share = shareView({ "a@example.com": grant("a@example.com", { revision: 2 }) });
  const draft = draftFromShare(share);
  draft.userUsageEdits["a@example.com"] = { action: "clear", expectedGrantRevision: 2 };
  assert.deepEqual(buildShareSettingsPatch(draft, share), {
    userUsageEdits: { "a@example.com": { action: "clear", expectedGrantRevision: 2 } },
  });
});

const accountCycle: AccountQuotaCycle = {
  streamIncarnation: "stream", sourceRef: "account", sourceEpoch: 1, bucketId: "weekly",
  cycleId: "first", cycleSequence: 1, cycleRevision: 4, startsAtMs: 1000, endsAtMs: 100000,
  observedAtMs: 3000, eventId: "initial", basis: "upstreamWindow",
};

test("a reset keeps local limits, follows untouched fields and requires fresh usage confirmation", () => {
  const email = "a@example.com";
  const original = shareView({ [email]: grant(email, { revision: 2, accountQuotaCycle: accountCycle,
    policy: { tokenLimit: 10, tokenPeriod: "accountReset", parallelLimit: 1 } }) });
  const local = draftFromShare(original);
  local.description = "my draft";
  local.userGrants[email] = { ...local.userGrants[email], policy: { ...local.userGrants[email].policy, tokenLimit: 20 } };
  local.userUsageEdits[email] = { action: "set", targetTokens: 9, expectedGrantRevision: 2,
    period: "accountReset", expectedAccountCycle: accountCycle };
  const remote = shareView({ [email]: grant(email, { revision: 3, accountQuotaCycle: accountCycle,
    policy: { tokenLimit: 10, tokenPeriod: "accountReset", parallelLimit: 5 } }),
    "new@example.com": grant("new@example.com") });
  remote.parallelLimit = 7;
  const cycle = { ...accountCycle, cycleId: "after-reset", cycleSequence: 2, cycleRevision: 1 };
  const { draft, usageCleared } = rebaseShareDraft(draftFromShare(original), local, draftFromShare(remote), { cycle, conflict: true });
  assert.equal(draft.description, "my draft");
  assert.equal(draft.parallelLimit, 7);
  assert.equal(draft.userGrants[email].policy.parallelLimit, 5);
  assert.ok(draft.userGrants["new@example.com"]);
  assert.ok(usageCleared);
  assert.deepEqual(draft.userUsageEdits, {});
  const patch = buildShareSettingsPatch(draft, remote);
  assert.equal(patch.userGrantEdits?.[email].expectedRevision, 3);
  assert.equal(patch.userGrantEdits?.[email].policy?.tokenLimit, 20);
  assert.deepEqual(patch.expectedAccountCycle, cycle);
  assert.equal(patch.userUsageEdits, undefined);
  assert.equal(patch.parallelLimit, undefined);
});

test("retry follows grant revisions and binds a calibration to its own preview", () => {
  const email = "b@example.com";
  const a = grant("a@example.com", { accountQuotaCycle: accountCycle, policy: { tokenPeriod: "accountReset" } });
  const original = shareView({ [a.email]: a, [email]: { ...a, email, revision: 2 } });
  const draft = draftFromShare(original);
  draft.userUsageEdits[email] = { action: "set", targetTokens: 15, expectedGrantRevision: 2,
    period: "accountReset", expectedAccountCycle: accountCycle };
  const cycle = { ...accountCycle, cycleRevision: 6, endsAtMs: 101000 };
  const remote = shareView({ [a.email]: a, [email]: { ...a, email, revision: 3, accountQuotaCycle: cycle } });
  const next = rebaseShareDraft(draftFromShare(original), draft, draftFromShare(remote));
  const patch = buildShareSettingsPatch(next.draft, remote);
  assert.equal(patch.userUsageEdits?.[email].targetTokens, 15);
  assert.equal(patch.userUsageEdits?.[email].expectedGrantRevision, 3);
  assert.deepEqual(patch.userUsageEdits?.[email].expectedAccountCycle, cycle);
  assert.deepEqual(patch.expectedAccountCycle, cycle);
  assert.ok(sameAccountWindow(cycle, { ...cycle, startsAtMs: 61000, endsAtMs: 161000 }));
  assert.ok(!sameAccountWindow(cycle, { ...cycle, endsAtMs: 161001 }));
  assert.ok(!sameAccountWindow(cycle, { ...cycle, endsAtMs: null }));
  assert.ok(!sameAccountWindow(cycle, { ...cycle, sourceEpoch: 2 }));
});

test("a changed window cannot reuse a signed calibration or a staged opening balance", () => {
  const email = "new@example.com";
  const share = shareView({});
  const local = draftFromShare(share);
  local.userGrants[email] = grant(email, {
    accountQuotaCycle: accountCycle,
    policy: { tokenPeriod: "accountReset", valueQuota: { limitUsdMicros: "1000000", tariffPolicyId: "api-equivalent-v1" } },
    quotaUnitConversion: { credential: "old", targetUsedPicos: "500" },
  });
  local.userValueUsageInitializations[email] = { windowId: "old", targetPicos: "500", reason: "opening" };
  const reset = rebaseShareDraft(draftFromShare(share), local, draftFromShare(share), {
    conflict: true, cycle: { ...accountCycle, sourceEpoch: 2 },
  });
  assert.equal(reset.draft.userGrants[email].policy.valueQuota?.limitUsdMicros, "1000000");
  assert.equal(reset.draft.userGrants[email].quotaUnitConversion, undefined);
  assert.deepEqual(reset.draft.userValueUsageInitializations, {});
  assert.deepEqual(reset.reviewConversions, [email]);
});

test("Gemini requires a signed binding to connect and a signed candidate to edit", () => {
  const provider: ShareAppProvider = {
    app: "gemini", id: "custom", name: "Custom", isCurrent: true, enabled: true,
    providerType: "codex", supportedApps: ["gemini"],
    geminiIngress: {profileId: "gemini.custom_http", driverId: "http.openai_responses"},
  };
  const share: ShareView = {
    ...shareView({}),
    appType: "codex", bindings: {codex: "custom", gemini: "custom"},
    support: {claude: false, codex: true, gemini: true},
    appProviders: {codex: [{id: "custom", name: "Custom", app: "codex", supportedApps: ["codex", "gemini"]}], gemini: [provider]},
  };
  assert.deepEqual(shareEnabledApps(share), ["codex", "gemini"]);
  for (const invalid of [{...provider, geminiIngress: undefined}, {...provider, id: "stale"}]) {
    const stale = {...share, appProviders: {...share.appProviders, gemini: [invalid]}};
    assert.deepEqual(shareEnabledApps(stale), ["codex"]);
    assert.deepEqual(shareProviderSupportedApps(stale), ["codex"]);
  }
  const configurable = {...share, bindings: {codex: "custom"}, appProviders: {...share.appProviders, gemini: [{...provider, isCurrent: false, enabled: false}]}};
  assert.deepEqual(shareEnabledApps(configurable), ["codex"]);
  assert.deepEqual(shareProviderSupportedApps(configurable), ["codex", "gemini"]);
});

test("historical Antigravity OAuth exposes only the signed Gemini API", () => {
  const claude: ShareAppProvider = {
    app: "claude", id: "agy", name: "Antigravity OAuth", isCurrent: true, enabled: true,
    providerType: "antigravity_oauth", supportedApps: ["claude", "gemini"],
  };
  const gemini: ShareAppProvider = {
    ...claude, app: "gemini",
    geminiIngress: { profileId: "gemini.antigravity_oauth", driverId: "special.antigravity_oauth" },
  };
  const share: ShareView = {
    ...shareView({}), bindings: { claude: "agy", gemini: "agy" },
    support: { claude: true, gemini: true, codex: false },
    appProviders: { claude: [claude], gemini: [gemini] },
  };
  assert.deepEqual(shareEnabledApps(share), ["gemini"]);
  assert.deepEqual(shareProviderSupportedApps(share), ["gemini"]);

  const historicalOnly = {
    ...share, bindings: { claude: "agy" }, appProviders: { claude: [claude] },
  };
  assert.deepEqual(shareEnabledApps(historicalOnly), []);
  assert.deepEqual(shareProviderSupportedApps(historicalOnly), []);
});
