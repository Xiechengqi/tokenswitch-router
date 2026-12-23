/*
 * Whether the home page shows the live map or only its one-line summary.
 * The choice is kept per browser; with no choice yet, phones start collapsed
 * because the 420px map would take half their screen.
 */
export const HOME_MAP_COLLAPSED_KEY = "tokenswitch_router_home_map_collapsed_v1";

export const HOME_MAP_SMALL_SCREEN_QUERY = "(max-width: 639px)";

export const HOME_MAP_REGION_ID = "home-live-map";

/** The stored choice wins; anything else falls back to the screen-size default. */
export function homeMapCollapsed(stored: unknown, smallScreen: boolean) {
  return typeof stored === "boolean" ? stored : smallScreen;
}

export const MAP_MINE_ONLY_PREFIX = "tokenswitch_map_mine_only_v1:";

/** Per-account key: another account on this browser starts from "all requests". */
export function mapMineOnlyKey(accountId: string) {
  return `${MAP_MINE_ONLY_PREFIX}${encodeURIComponent(accountId)}`;
}

/** The viewer's requests still running; `null` until their list has loaded. */
export function myInflightCount(events: { isInflight?: boolean }[] | null) {
  return events ? events.filter((event) => event.isInflight).length : null;
}

/**
 * Requests running towards a country, which decide its flow line and pulsing
 * dot: the viewer's own with "mine only" on, otherwise the Router's count.
 */
export function countryInflight(mineOnly: boolean, routerCount: number | undefined, ownCount: number | undefined) {
  return (mineOnly ? ownCount : routerCount) || 0;
}
