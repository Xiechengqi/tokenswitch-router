import type { AppLocale } from "@/lib/i18n";
import type { ShareUpstreamProvider } from "@/lib/types";
import { isApiProviderRuntime, providerQuotaStatusLine, providerQuotaDetails, providerStatusIdentity, runtimeApiUrl } from "./share-dashboard-utils";

/** Both cards use this account view; adapters supply only viewer-authorized data. */
export function shareAccountPresentation(runtime: ShareUpstreamProvider | undefined, locale: AppLocale, options: {
  allowIdentityFallback?: boolean;
  api?: boolean;
  publicApiLabel?: string;
  now?: number;
} = {}) {
  const api = options.api ?? isApiProviderRuntime(runtime);
  const now = options.now ?? Date.now();
  const apiLine = api ? options.publicApiLabel ?? runtimeApiUrl(runtime) : "";
  const primaryLine = apiLine || providerQuotaStatusLine(runtime, locale, now);
  const identityLine = api ? (apiLine ? "-" : "") : providerStatusIdentity(runtime, options.allowIdentityFallback);
  return {
    primaryLine,
    ...(!api && runtime?.providerType === "claude_oauth" && runtime.quota?.claudeLimitResets?.length
      ? { showFullQuota: true } : {}),
    identityLine,
    primaryTitle: api ? primaryLine : providerQuotaDetails(runtime, locale, now),
    identityTitle: identityLine || undefined,
    primaryMonospace: Boolean(apiLine && !options.publicApiLabel),
  };
}
