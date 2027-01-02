import { CORE_SHARE_APPS, shareEnabledApps } from "@/lib/share-app";
import type { DashboardClient, ShareView } from "@/lib/types";
import { providerActualModelNames, resolveShareAppRuntime } from "./share-dashboard-utils";

/** "Opus 5.6" and "claude-opus-5-6" name the same model. */
const fold = (value?: string) => String(value || "").toLocaleLowerCase().replace(/[\s._/-]+/g, "");

/** The site's own domain is in many addresses, so "gpt" would match every sgptokenswitch.cc account. */
const emailText = (value: string | undefined, query: string) =>
  query.includes("@") ? value : value?.replace(/@[^\s@]*$/, "");

/** API-key suppliers report the bare protocol ("claude" for GLM) as their type. */
const isProtocolName = (value?: string) => CORE_SHARE_APPS.some((app) => app === value?.trim().toLowerCase());

export function includesQuery(values: Array<string | undefined>, query: string) {
  return values.some((value) => String(value || "").toLocaleLowerCase().includes(query));
}

export function clientMatchesQuery(client: DashboardClient, query: string) {
  return includesQuery([
    client.installation.id,
    emailText(client.installation.ownerEmail, query),
    client.installation.countryCode,
    client.installation.region,
    client.installation.platform,
    client.installation.appVersion,
    client.clientTunnel?.subdomain,
    // Same domain problem as the addresses; a pasted link always has a dot.
    query.includes(".") ? client.clientTunnel?.tunnelUrl : undefined,
    emailText(client.clientTunnel?.ownerEmail, query),
  ], query);
}

export function shareMatchesQuery(share: ShareView, query: string) {
  const names = [
    share.shareId,
    share.subdomain,
    share.description,
    share.providerId,
    share.providerIdentity?.displayName,
    emailText(share.shareName, query),
    emailText(share.ownerEmail, query),
  ];
  const models: Array<string | undefined> = [];
  for (const app of shareEnabledApps(share)) {
    const runtime = resolveShareAppRuntime(share, app);
    names.push(runtime?.providerName, ...[runtime?.providerType, runtime?.kind].filter((type) => !isProtocolName(type)));
    const passthrough = runtime?.modelPolicy?.mode === "passthrough";
    const fixed = passthrough ? "" : providerActualModelNames(runtime);
    models.push(fixed);
    if (passthrough) {
      for (const request of share.recentRequests || []) {
        if (request.appType === app && request.statusCode >= 200 && request.statusCode < 300) {
          models.push(request.actualModel || request.model);
        }
      }
    }
    // Claude and Gemini are also model brands: a Share answering them with GLM is not one.
    if (app === "codex" || !fold(fixed)) names.push(app);
  }
  const model = fold(query);
  return includesQuery(names, query) || (!!model && models.some((value) => fold(value).includes(model)));
}
