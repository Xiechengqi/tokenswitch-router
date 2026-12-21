import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  ALL_PROVIDERS,
  BOARD_VIEWS,
  personalClients,
  boardProviderTabs,
  boardViewFrom,
  groupSharesByClient,
  matchesProvider,
  matchesProviders,
  providerSelectionFrom,
  rentableFirst,
  shareInStatusTab,
} from "@/components/dashboard/board-share-view";
import type { DashboardClient, ShareView } from "@/lib/types";

function share(shareId: string, familyId?: string, overrides: Partial<ShareView> = {}): ShareView {
  return {
    shareId,
    capacityPoolId: shareId,
    shareName: shareId,
    freeAccess: false,
    subdomain: shareId,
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
    providerIdentity: familyId
      ? { schemaVersion: 1, familyId, category: "official", displayName: familyId.toUpperCase(), catalogVersion: "1" }
      : undefined,
    ...overrides,
  };
}

test("an unknown stored view falls back to the first view, Share", () => {
  assert.deepEqual(BOARD_VIEWS, ["share", "client"]);
  assert.equal(boardViewFrom("share"), "share");
  assert.equal(boardViewFrom("client"), "client");
  assert.equal(boardViewFrom("grid"), "share");
  assert.equal(boardViewFrom(null), "share");
});

test("provider tabs list every provider and count only what the other filters leave", () => {
  const all = [share("a", "openai"), share("b", "openai"), share("c", "anthropic"), share("d")];
  const tabs = boardProviderTabs(all, [all[0], all[2], all[3]]);
  assert.deepEqual(tabs.map((tab) => [tab.key, tab.count]), [
    ["anthropic", 1],
    ["openai", 1],
    ["unknown", 1],
  ]);
  const narrowed = boardProviderTabs(all, [all[2]]);
  assert.deepEqual(narrowed.map((tab) => [tab.key, tab.count]), [["anthropic", 1], ["openai", 0], ["unknown", 0]]);
  assert.ok(matchesProvider(all[0], ALL_PROVIDERS));
  assert.ok(matchesProvider(all[0], "openai"));
  assert.ok(!matchesProvider(all[2], "openai"));
});

test("provider tabs select several providers, and old single-provider preferences carry over", () => {
  const all = [share("a", "openai"), share("b", "anthropic"), share("c", "zen")];
  assert.deepEqual(all.filter(item => matchesProviders(item, [])).map(item => item.shareId), ["a", "b", "c"]);
  assert.deepEqual(all.filter(item => matchesProviders(item, ["openai", "zen"])).map(item => item.shareId), ["a", "c"]);
  assert.deepEqual(providerSelectionFrom(ALL_PROVIDERS), []);
  assert.deepEqual(providerSelectionFrom("openai"), ["openai"]);
  assert.deepEqual(providerSelectionFrom(["openai", "openai", 3, "all", "zen"]), ["openai", "zen"]);
  assert.deepEqual(providerSelectionFrom(null), []);
});

test("Shares with a free seat come first and the order is otherwise kept", () => {
  const list = [share("a"), share("b"), share("c"), share("d")];
  assert.deepEqual(rentableFirst(list, new Set(["c", "a"])).map((item) => item.shareId), ["a", "c", "b", "d"]);
  assert.equal(rentableFirst(list, new Set()), list);
  assert.equal(rentableFirst(list, new Set(["x"])), list);
});

test("status tabs read a Share's own state and count available as online", () => {
  const offline = share("o", undefined, { isOnline: false });
  const available = share("v", undefined, { operationalSummary: { state: "available", additionalReasonCount: 0 } });
  assert.ok(shareInStatusTab(offline, "offline"));
  assert.ok(!shareInStatusTab(offline, "online"));
  assert.ok(shareInStatusTab(available, "online"));
  assert.ok(shareInStatusTab(offline, "all"));
});

test("the board has a Client/Share view switch, provider tabs and no rentable-only filter", () => {
  const board = readFileSync(new URL("./client-board.tsx", import.meta.url), "utf8");
  assert.match(board, /usePersistentState<BoardView>\("tokenswitch_router_board_view_v2", "share"\)/);
  assert.match(board, /aria-label=\{t\("dashboard\.providerFilter"\)\}/);
  assert.doesNotMatch(board, /rentableSharesOnly|filterRentableShares/);
  assert.match(board, /matchesProviders\(share, providerFilterKey \? providerFilterKey\.split\("\\n"\) : \[\]\)/);
});

test("Mine groups only the supplied Shares and retains unlinked cards and display order", () => {
  const host = { installation: { id: "host" }, shareIds: ["a", "private", "b"] } as DashboardClient;
  const hosts = new Map((host.shareIds ?? []).map(id => [id, host]));
  const visible = [share("b"), share("unlinked"), share("a")];
  const groups = groupSharesByClient(visible, hosts);
  assert.deepEqual([...groups.byClient], [["host", [visible[0], visible[2]]]]);
  assert.deepEqual(groups.unlinked, [visible[1]]);
  assert.equal(groupSharesByClient([visible[1]], hosts).byClient.size, 0);
});

test("Mine keeps direct access in the connection dialog and routing controls off Share cards", () => {
  const card = readFileSync(new URL("./share-card.tsx", import.meta.url), "utf8");
  const board = readFileSync(new URL("./client-board.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(card, /directApiUrl|modelRoutes|onAddModelRoute|modelHub\.(directEndpoint|mapModel)/);
  assert.match(board, /<ShareConnectDialog\b[^>]*directApiUrl=\{routingShareById\.get\(connectShareId\)\?\.directApiUrl\}/);
});

test("Mine includes empty owned clients and unique rented installations, never a grant's host", () => {
  const clients = [
    { installation: { id: "empty", ownerEmail: "ME@example.org" }, shareIds: [] },
    { installation: { id: "host", ownerEmail: "other@example.org" }, shareIds: ["granted"] },
    { installation: { id: "both", ownerEmail: "me@example.org" } },
  ] as DashboardClient[];
  const rentals = ["both", "remote", "remote"].map(installationId => ({ installationId }));
  const mine = personalClients(clients, "me@example.org", rentals);
  assert.deepEqual([...mine.boardIds], ["empty"]);
  assert.equal(mine.count, 3);
  assert.equal(mine.workspaces.length, 2);
  assert.equal(personalClients(clients, "", rentals).count, 0);
  const tenant = { installation: { id: "tenant" }, rental: { tenantEmail: "me@example.org" } } as DashboardClient;
  assert.equal(personalClients([tenant], "me@example.org", []).count, 1);
  assert.equal(personalClients([tenant], "other@example.org", [{installationId: "old", releasedAt: 1}]).count, 0);
});

test("Mine, Favorites and All select the resource scope independently of the provider buttons", () => {
  const board = readFileSync(new URL("./client-board.tsx", import.meta.url), "utf8");
  const scope = board.slice(board.indexOf('t("dashboard.boardScope")'), board.indexOf('t("dashboard.providerFilter")'));
  const providers = board.slice(board.indexOf("{providerTabs.map"), board.indexOf("{showWorkspaces &&"));
  assert.match(scope, /\["mine", \.\.\.\(favorites\.enabled \? \["favorites"\] as const : \[\]\), "all"\]/);
  assert.match(scope, /aria-pressed=\{on\}/);
  assert.match(scope, /selectScope\(scope === "mine", scope === "favorites"\)/);
  assert.doesNotMatch(scope, /setProviderFilter/);
  assert.match(providers, /setProviderFilter\(on \? providerFilter\.filter\(key => key !== tab\.key\) : \[\.\.\.providerFilter, tab\.key\]\)/);
  assert.doesNotMatch(providers, /selectScope|setUrlMine/);
  const all = [share("a", "alpha"), share("b", "beta"), share("c", "beta")];
  const mine = all.slice(0, 2);
  for (const list of [mine, all]) {
    const shown = list.filter(item => matchesProvider(item, "beta"));
    const beta = boardProviderTabs(all, list).find(tab => tab.key === "beta");
    assert.equal(beta?.count, shown.length);
    assert.deepEqual(shown.map(item => item.shareId), list === mine ? ["b"] : ["b", "c"]);
  }
});
