import assert from "node:assert/strict";
import test from "node:test";

import { interpolate } from "@/lib/i18n";
import zh from "@/lib/i18n-catalogs/zh-CN/clients";
import type { ShareSettingsPatch, ShareUserGrant, ShareView } from "@/lib/types";
import { formatDateTime } from "@/lib/utils";
import type { TFn } from "../share-dashboard-utils";
import { saveAfterPolicyReview, shareLimitNotice } from "./share-policy-review";
import { parseUserParallelLimit, shareParallelCeiling, toggleUserParallelUnlimited, updateUserParallelInput, userParallelDraft } from "./share-user-policy-batch";
import { buildShareEditDraft, buildShareEditPatch } from "./share-edit-draft";

function grant(
  email: string,
  overrides: Partial<ShareUserGrant> = {},
): ShareUserGrant {
  return {
    email,
    role: email.endsWith("owner@example.com") ? "owner" : "shareto",
    active: true,
    policy: { tokenPeriod: "lifetime" },
    ...overrides,
  };
}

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

const rented = { ...shareView({}), affectedBuyers: 2, tokensUsed: 810_703 };
const local: TFn = (key, values) => interpolate(zh[key as keyof typeof zh], values);
const warning = (patch: ShareSettingsPatch, overrides: Partial<ShareView> = {}) =>
  shareLimitNotice({ ...rented, ...overrides }, patch, "zh-CN", local);
const earlier = "2030-12-29T12:00:00Z";
const later = "2030-12-29T14:00:00Z";

test("setting or lowering the total limit warns immediately at or below usage and shows the remainder above it", () => {
  for (const [tokenLimit, limit] of [[800_000, "80万"], [rented.tokensUsed, "81.0703万"]] as const) {
    const notice = warning({ tokenLimit })!;
    assert.equal(notice.title, "有 2 位付费买家正在使用");
    assert.deepEqual(notice.lines, [local("dashboard.shareEdit.stopNow", {
      limit, used: "81.07万",
    })]);
  }
  const lowered = warning({ tokenLimit: 1_000_000 }, { tokenLimit: 1_200_000 })!;
  assert.deepEqual(lowered.lines, [local("dashboard.shareEdit.remaining", {
    limit: "100万", used: "81.07万", left: "18.92万",
  })]);
});

test("setting a finite expiry or moving it earlier warns in local time", () => {
  for (const expiresAt of [rented.expiresAt, later]) {
    const notice = warning({ expiresAt: earlier }, { expiresAt })!;
    assert.deepEqual(notice.lines, [local("dashboard.shareEdit.expiry", { date: formatDateTime(earlier, "zh-CN") })]);
    assert.deepEqual(notice.details, [local("dashboard.shareEdit.resume")]);
  }
});

test("unchanged, raised, extended, removed and restored limits need no review", () => {
  const saved = { ...rented, tokenLimit: 900_000, expiresAt: earlier };
  assert.equal(warning({}, saved), undefined);
  assert.equal(warning({ tokenLimit: 1_000_000, expiresAt: later }, saved), undefined);
  assert.equal(warning({ tokenLimit: -1, expiresAt: rented.expiresAt }, saved), undefined);
  const draft = buildShareEditDraft(saved);
  const edited = { ...draft, tokenLimitInput: "0.8", expiresPermanent: true };
  const restored = { ...edited, tokenLimitInput: "0.900", expiresPermanent: false };
  assert.equal(warning(buildShareEditPatch(restored, saved), saved), undefined);
});

test("new, inactive and unrented shares need no limit review", () => {
  for (const share of [{ shareId: "" }, { shareStatus: "paused" }, { affectedBuyers: 0 }, { affectedBuyers: undefined }]) {
    assert.equal(warning({ tokenLimit: 800_000, expiresAt: earlier }, share), undefined);
  }
});

test("one combined policy confirmation precedes writes and cancellation skips PATCH even without an embedded editor", async () => {
  const draft = { ...buildShareEditDraft(rented), tokenLimitUnlimited: false, tokenLimitInput: "0.8" };
  const patch = buildShareEditPatch(draft, rented);
  const limits = warning(patch)!;
  const model = { title: "Older count", lines: ["Model changed"], details: ["Rental terms"] };
  for (const embedded of [undefined, model]) {
    const calls: string[] = [];
    const submit = (accept: boolean) => saveAfterPolicyReview(
      embedded && Promise.resolve(embedded), limits, async (notice) => {
        calls.push("confirm");
        assert.equal(notice.title, limits.title);
        assert.deepEqual(notice.lines, [...(embedded?.lines ?? []), ...limits.lines]);
        assert.deepEqual(notice.details, [...(embedded?.details ?? []), ...limits.details]);
        return accept;
      }, () => true, async () => { calls.push("PATCH"); },
    );
    await submit(false);
    assert.deepEqual(calls, ["confirm"]);
    assert.deepEqual(buildShareEditPatch(draft, rented), patch);
    await submit(true);
    assert.deepEqual(calls, ["confirm", "confirm", "PATCH"]);
  }
});

test("unchanged settings send no grants, runtime snapshots, or market tombstones", () => {
  const share = shareView({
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
  });
  const patch = buildShareEditPatch(buildShareEditDraft(share), share);
  assert.deepEqual(patch, {});
});

test("App choice follows configuredSupport and is sent only when the owner changes it", () => {
  const share: ShareView = {
    ...shareView({}),
    bindings: { claude: "provider-claude", codex: "provider-codex" },
    support: { claude: true, codex: false, gemini: false },
    configuredSupport: { claude: true, codex: true, gemini: false },
  };
  const draft = buildShareEditDraft(share);
  assert.deepEqual(draft.enabledApps, { claude: true, codex: true, gemini: false },
    "an App the Client disabled on the Provider stays selected");
  assert.equal(buildShareEditPatch(draft, share).support, undefined);
  draft.description = "Renamed";
  assert.equal(buildShareEditPatch(draft, share).support, undefined, "other edits never carry support");
  draft.enabledApps = { ...draft.enabledApps, claude: false };
  assert.deepEqual(buildShareEditPatch(draft, share).support, { claude: false, codex: true, gemini: false },
    "an App edit keeps the disabled-but-kept App selected");
});

test("legacy Clients receive no App selection edits", () => {
  const share = shareView({});
  const draft = buildShareEditDraft(share);
  draft.enabledApps = { claude: false, codex: true, gemini: false };
  draft.description = "Renamed";
  assert.deepEqual(buildShareEditPatch(draft, share), { description: "Renamed" });
});

test("opening USD usage travels with only a new active ordinary USD grant, never as Token usage", () => {
  const share = shareView({"existing@example.com": grant("existing@example.com", {revision: 2})});
  const draft = buildShareEditDraft(share);
  const valueQuota = {limitUsdMicros: "1000000", tariffPolicyId: "api-equivalent-v1" as const};
  draft.userGrants["new@example.com"] = grant("new@example.com", {policy: {tokenPeriod: "day", valueQuota}});
  const opening = {targetPicos: "123456789123", windowId: "Day:1:2", reason: "Opening amount"};
  draft.userValueUsageInitializations = {"new@example.com": opening, "existing@example.com": opening, "removed@example.com": opening};
  const patch = buildShareEditPatch(draft, share);
  assert.deepEqual(patch.userValueUsageInitializations, {"new@example.com": opening});
  assert.equal(patch.userGrantEdits?.["new@example.com"].expectedRevision, 0);
  assert.equal(patch.userUsageEdits, undefined);
  draft.userGrants["new@example.com"].policy = {tokenPeriod: "day", tokenLimit: 100};
  assert.equal(buildShareEditPatch(draft, share).userValueUsageInitializations, undefined);
  assert.deepEqual(buildShareEditDraft(share).userValueUsageInitializations, {});
  draft.userGrants["existing@example.com"].policy = {tokenPeriod: "day", valueQuota};
  assert.deepEqual(buildShareEditPatch(draft, share).userValueUsageInitializations,
    {"existing@example.com": opening}, "never silently drop a stale initialization; the Server must reject it");
});

test("account quota background updates do not dirty an open draft; usage edits keep the frozen cycle", () => {
  const cycle: NonNullable<ShareUserGrant["accountQuotaCycle"]> = { streamIncarnation: "stream", sourceRef: "opaque",
    sourceEpoch: 1, bucketId: "weekly", cycleId: "cycle", cycleSequence: 1, cycleRevision: 1,
    startsAtMs: 4123, basis: "publicAnnouncement", observedAtMs: 5000, eventId: "event" };
  const accountGrant = grant("owner@example.com", { role: "owner", revision: 3,
    policy: { tokenPeriod: "accountReset", tokenLimit: 100 }, accountQuotaCycle: cycle });
  const original = shareView({ "owner@example.com": accountGrant });
  const draft = buildShareEditDraft(original);
  const refreshed = structuredClone(original);
  refreshed.userGrants!["owner@example.com"].accountQuotaCycle = { ...cycle, cycleRevision: 2, startsAtMs: 4124 };
  refreshed.userGrants!["owner@example.com"].usageQuota = { period: "accountReset", windowStartsAtMs: 4124,
    effectiveTokensUsed: 50, observedTokensUsed: 50, manualOffsetTokens: 0, observedRequestsCount: 1, rebaseApplies: false, usageWatermark: 10 };
  assert.deepEqual(buildShareEditPatch(draft, refreshed), {});
  draft.userUsageEdits = { "owner@example.com": { action: "set", targetTokens: 5, expectedGrantRevision: 3, expectedAccountCycle: cycle } };
  const patch = buildShareEditPatch(draft, refreshed);
  assert.equal(patch.userUsageEdits?.["owner@example.com"].expectedAccountCycle?.cycleRevision, 1);
  assert.equal(patch.expectedAccountCycle?.cycleRevision, 1);
});

test("buildShareEditPatch writes a manual shareto over a revoked market tombstone", () => {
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
      revision: 7,
    }),
  });
  const draft = buildShareEditDraft(share);
  draft.userGrants["renter@example.com"] = grant("renter@example.com", {
    role: "shareto",
    active: true,
    manager: "manual",
    policy: { tokenPeriod: "lifetime", tokenLimit: 800 },
  });
  const patch = buildShareEditPatch(draft, share);
  const restored = patch.userGrantEdits?.["renter@example.com"];
  assert.equal(patch.userGrants, undefined);
  assert.equal(restored?.expectedRevision, 7);
  assert.equal(restored?.policy?.tokenLimit, 800);
});

test("multi-user edits are sparse and never include observed usage", () => {
  const share = shareView({
    "a@example.com": grant("a@example.com", { revision: 3, policy: { tokenPeriod: "lifetime", parallelLimit: 2 } }),
    "b@example.com": grant("b@example.com", { revision: 9, policy: { tokenPeriod: "lifetime", parallelLimit: 4 } }),
    "c@example.com": grant("c@example.com", { revision: 1 }),
  });
  const draft = buildShareEditDraft(share);
  for (const email of ["a@example.com", "b@example.com"]) {
    draft.userGrants[email] = { ...draft.userGrants[email], policy: { tokenPeriod: "lifetime", parallelLimit: 8 } };
  }
  const patch = buildShareEditPatch(draft, share);
  assert.deepEqual(Object.keys(patch), ["userGrantEdits"]);
  assert.deepEqual(Object.keys(patch.userGrantEdits!), ["a@example.com", "b@example.com"]);
  assert.equal(patch.userGrantEdits?.["a@example.com"].expectedRevision, 3);
  assert.equal(patch.userGrantEdits?.["b@example.com"].expectedRevision, 9);
  assert.equal(patch.userUsageEdits, undefined);
});

test("revoking a user drops only that user's staged calibration", () => {
  const share = shareView({ "a@example.com": grant("a@example.com", { revision: 4 }) });
  const draft = buildShareEditDraft(share);
  draft.userUsageEdits["a@example.com"] = { action: "set", targetTokens: 10 };
  delete draft.userGrants["a@example.com"];
  assert.deepEqual(buildShareEditPatch(draft, share), {
    userGrantEdits: { "a@example.com": { expectedRevision: 4, policy: null } },
  });
});

test("user concurrency defaults to 10, preserves unlimited, and restores the last valid input", () => {
  const finite = userParallelDraft(undefined, false);
  assert.equal(parseUserParallelLimit(finite), 10);
  assert.equal(parseUserParallelLimit(userParallelDraft()), undefined);
  assert.equal(parseUserParallelLimit(userParallelDraft(18)), 18);
  // The Share total is named only when it is the lower limit.
  assert.equal(shareParallelCeiling(finite, 8), 8);
  assert.equal(shareParallelCeiling(userParallelDraft(), 8), 8);
  assert.equal(shareParallelCeiling(userParallelDraft(8), 8), undefined);
  assert.equal(shareParallelCeiling(userParallelDraft(50), undefined), undefined);
  assert.equal(shareParallelCeiling(userParallelDraft(50), Number.NaN), undefined);
  const entered = updateUserParallelInput(finite, "19");
  const invalid = updateUserParallelInput(entered, "1.5");
  const unlimited = toggleUserParallelUnlimited(invalid, true);
  assert.equal(parseUserParallelLimit(unlimited), undefined);
  assert.equal(parseUserParallelLimit(toggleUserParallelUnlimited(unlimited, false)), 19);
  for (const value of ["0", "-1", "1.5", "1e2", "4294967296"]) {
    assert.ok(Number.isNaN(parseUserParallelLimit(updateUserParallelInput(finite, value))));
  }
  assert.equal(parseUserParallelLimit(updateUserParallelInput(finite, "4294967295")), 4294967295);
});

test("ordinary edits cannot change or remove a market role",()=>{
 const email="token@example.com";
 const share=shareView({[email]:grant(email,{role:"token_market",revision:3})});
 const draft=buildShareEditDraft(share);
 draft.userGrants[email].policy={tokenPeriod:"lifetime",parallelLimit:2};
 assert.equal(buildShareEditPatch(draft,share).userGrantEdits?.[email],undefined);
 delete draft.userGrants[email];
 assert.equal(buildShareEditPatch(draft,share).userGrantEdits?.[email],undefined);
});
