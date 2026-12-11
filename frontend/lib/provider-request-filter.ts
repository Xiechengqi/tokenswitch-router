import type { MessageKey } from "./i18n";
import type { RequestModelFilter, ShareView } from "./types";
import { CORE_SHARE_APPS, shareSelectableApps, type CoreShareApp } from "./share-app";

export function requestFilterSummary(filter?: RequestModelFilter, t?: (key: MessageKey) => string) {
  if (!filter || (filter.mode === "denylist" && !filter.models.length)) return "";
  const mode = t
    ? t(
        filter.mode === "allowlist"
          ? "dashboard.providerFilter.allowlist"
          : "dashboard.providerFilter.denylist",
      )
    : filter.mode;
  return [mode, filter.models.join(", ")].join(" · ");
}

export function boundProvider(share: ShareView, app: CoreShareApp) {
  return share.appProviders?.[app]?.find((provider) => provider.id === share.bindings?.[app]);
}

/** A Bundle owns one editor even when its bound interfaces have different rules. */
export function shareInterfaceGroups(share: ShareView, selectable = shareSelectableApps(share)) {
  const rows = CORE_SHARE_APPS.flatMap((app) => {
    const bound = boundProvider(share, app);
    const runtime = !share.appProviders?.[app]?.length || bound ? share.appRuntimes?.[app] : undefined;
    if (!selectable.includes(app) && !share.bindings?.[app] && !runtime) return [];
    return [{ app, bound, runtime, policy: bound?.modelPolicy ?? runtime?.modelPolicy,
      scope: bound?.modelPolicyScope ?? runtime?.modelPolicyScope,
      source: bound?.modelPolicySource ?? runtime?.modelPolicySource }];
  });
  const groups = new Map<string, typeof rows>();
  for (const row of rows) {
    const key = row.bound?.bundleId ? "bundle:" + row.bound.bundleId : "app:" + row.app;
    const group = groups.get(key);
    if (group) group.push(row);
    else groups.set(key, [row]);
  }
  return groups;
}
