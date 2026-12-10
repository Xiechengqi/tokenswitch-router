import type { MessageKey } from "./i18n";
import type { RequestModelFilter, ShareView } from "./types";
import { CORE_SHARE_APPS, type CoreShareApp } from "./share-app";

export function requestFilterSummary(filter?: RequestModelFilter, t?: (key: MessageKey) => string) {
  if (!filter) return "";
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

export function sharePolicyGroups(share: ShareView) {
  const rows = CORE_SHARE_APPS.flatMap((app) => {
    const bound = boundProvider(share, app);
    const runtime = !share.appProviders?.[app]?.length || bound ? share.appRuntimes?.[app] : undefined;
    if (!share.bindings?.[app] && !bound && !runtime) return [];
    const policy = bound?.modelPolicy ?? runtime?.modelPolicy;
    const scope = bound?.modelPolicyScope ?? runtime?.modelPolicyScope;
    const source = bound?.modelPolicySource ?? runtime?.modelPolicySource;
    const bundle = bound?.bundleId;
    const key = bundle && scope === "global" ? JSON.stringify([bundle, policy, source]) : app;
    return [{ key, apps: [app], bundle, scope, source, policy }];
  });
  const groups = new Map<string, (typeof rows)[number]>();
  for (const row of rows) {
    const group = groups.get(row.key);
    if (group) group.apps.push(...row.apps);
    else groups.set(row.key, row);
  }
  return Array.from(groups.values());
}
