import type { AppLocale } from "@/lib/i18n";
import type { ShareUpstreamProvider } from "@/lib/types";
import { isApiProviderRuntime, providerApiEndpoint, providerQuotaStatusLine, providerQuotaDetails, providerStatusIdentity } from "./share-dashboard-utils";

/** Both cards use this account view; adapters supply only viewer-authorized data. */
export function shareAccountPresentation(runtime: ShareUpstreamProvider | undefined, locale: AppLocale, options: {
  allowIdentityFallback?: boolean;
  api?: boolean;
  publicApiLabel?: string;
} = {}) {
  const api = options.api ?? (runtime ? isApiProviderRuntime(runtime) : false);
  const now = Date.now();
  const primaryLine = api
    ? options.publicApiLabel ?? providerApiEndpoint(runtime)
    : providerQuotaStatusLine(runtime, locale, now);
  const identityLine = api ? "-" : providerStatusIdentity(runtime, options.allowIdentityFallback);
  return {
    primaryLine,
    ...(!api && runtime?.providerType === "claude_oauth" && runtime.quota?.claudeLimitResets?.length
      ? { showFullQuota: true } : {}),
    identityLine,
    primaryTitle: api ? primaryLine : providerQuotaDetails(runtime, locale, now),
    identityTitle: identityLine,
    primaryMonospace: api && !options.publicApiLabel,
  };
}
