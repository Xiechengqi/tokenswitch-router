import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { countryInflight, HOME_MAP_COLLAPSED_KEY, homeMapCollapsed, MAP_MINE_ONLY_PREFIX, mapMineOnlyKey, myInflightCount } from "@/components/dashboard/home-map-state";

test("a stored map choice wins and phones start collapsed without one", () => {
  assert.equal(homeMapCollapsed(true, false), true);
  assert.equal(homeMapCollapsed(false, true), false);
  assert.equal(homeMapCollapsed(null, true), true);
  assert.equal(homeMapCollapsed(null, false), false);
  assert.equal(homeMapCollapsed("yes", false), false);
  assert.equal(HOME_MAP_COLLAPSED_KEY, "tokenswitch_router_home_map_collapsed_v1");
});

test("the home map reads the choice synchronously and drops the map when collapsed", () => {
  const page = readFileSync(new URL("./clients-page.tsx", import.meta.url), "utf8");
  assert.match(page, /<HomeMap data=\{data\} \/>/);
  assert.doesNotMatch(page, /<LiveMap/);

  const homeMap = readFileSync(new URL("./home-map.tsx", import.meta.url), "utf8");
  assert.match(homeMap, /React\.useSyncExternalStore\(subscribe, getSnapshot, getServerSnapshot\)/);
  assert.match(homeMap, /if \(collapsed == null\) return <div className="h-11 sm:h-\[420px\]" aria-hidden="true" \/>;/);
  const branches = homeMap.slice(homeMap.indexOf("if (!collapsed)"));
  assert.equal(branches.match(/<LiveMap/g)?.length, 1);
  assert.match(branches, /<StatsStrip data=\{data\}/);
});

test("the map's mine-only choice is stored per account", () => {
  assert.equal(mapMineOnlyKey("user-1"), `${MAP_MINE_ONLY_PREFIX}user-1`);
  assert.notEqual(mapMineOnlyKey("user-1"), mapMineOnlyKey("user-2"));
  // Account ids never break out of the key namespace.
  assert.equal(mapMineOnlyKey("a:b/c"), `${MAP_MINE_ONLY_PREFIX}a%3Ab%2Fc`);
});

test("mine only counts the viewer's running requests, not the Router's", () => {
  assert.equal(myInflightCount(null), null);
  assert.equal(myInflightCount([]), 0);
  assert.equal(myInflightCount([{ isInflight: true }, { isInflight: false }, {}]), 1);

  // Other people's requests to a country draw no line and no pulse.
  assert.equal(countryInflight(true, 5, undefined), 0);
  assert.equal(countryInflight(true, 5, 2), 2);
  assert.equal(countryInflight(false, 5, undefined), 5);
  assert.equal(countryInflight(false, undefined, 2), 0);
});
