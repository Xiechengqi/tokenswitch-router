import { boundProviderIdForShareApp, shareAppApiEnabled } from "./share-app";
import { shareSetupOrigin } from "./share-onboarding";
import type { ShareView } from "./types";

type ImageOperation = "image.generate" | "image.edit";

function imageAccess(share: ShareView, email: string, operation: ImageOperation) {
  const grant = share.userGrants?.[email.trim().toLowerCase()];
  if (grant && (!grant.active || (grant.policy.expiresAt != null && grant.policy.expiresAt <= Date.now()))) {
    return false;
  }
  const apps = grant?.policy.allowedApps;
  if (apps?.length && !apps.includes("codex")) return false;
  // The owner's editable selections can include operations awaiting approval.
  if (share.grantCapabilityPolicy) return grant?.effectiveOperations?.includes(operation) ?? false;
  const policy = share.capabilityPolicy;
  return !!policy?.allowedOperations.includes(operation)
    && (grant?.policy.allowedOperations?.includes(operation) ?? true)
    && (policy.operationBindings?.[operation]?.some(binding => binding.app === "codex") ?? true);
}

function imageCurl(operation: ImageOperation, url: string, model: string) {
  const args = operation === "image.generate" ? [
    "-H 'Content-Type: application/json'",
    `-d '${JSON.stringify({
      model,
      prompt: "A blue circle on a white background",
      size: "1024x1024",
      quality: "medium",
      output_format: "png",
    }, null, 2)}'`,
  ] : [
    `-F 'model=${model}'`,
    "-F 'image=@input.png'",
    "-F 'prompt=Change the background to light blue'",
    "-F 'size=1024x1024' -F 'quality=medium' -F 'output_format=png'",
  ];
  return [
    `curl -sS -X POST '${url}'`,
    "-H 'Authorization: Bearer <YOUR_API_KEY>'",
    ...args,
  ].join(" \\\n  ");
}

export function shareImageApi(share: ShareView, email: string, baseUrl: string) {
  const origin = shareSetupOrigin(baseUrl);
  const id = boundProviderIdForShareApp(share, "codex");
  if (!origin || !id || !shareAppApiEnabled(share, "codex")) return;
  const bound = share.appProviders?.codex?.find(provider => provider.enabled && provider.id === id);
  if (!bound) return;

  // Only OAuth reports a transport policy. The official API Key profile
  // always calls Images directly. Other Codex-compatible providers may not.
  const publicApi = bound.providerIdentity?.familyId === "family.openai_api_key";
  const mode = bound.codexImagePolicy?.api
    ?? (publicApi ? "images" : bound.codexImageGenerationEnabled ? "legacy" : undefined);
  if (!mode) return;
  if (mode === "disabled") return { mode } as const;

  // The bridge selects its own text driver. Images callers pass an image
  // model even when the provider has pinned its upstream text model.
  const models = publicApi ? ["gpt-image-2.6-flare", "gpt-image-2", "gpt-image-2.6-sunburst"] : ["gpt-image-2"];
  const model = models.find(candidate => [bound.modelPolicy, share.appRuntimes?.codex?.modelPolicy].every(policy => {
    const filter = policy?.mode === "passthrough" ? policy.requestFilter : undefined;
    return !filter || filter.models.includes(candidate) === (filter.mode === "allowlist");
  }));
  if (!model) return { mode: "filtered" } as const;
  const endpoint = (operation: ImageOperation, path: string) => {
    const url = origin + path;
    return { operation, url, curl: imageAccess(share, email, operation) ? imageCurl(operation, url, model) : undefined };
  };
  return {
    mode, model,
    endpoints: [
      endpoint("image.generate", "/v1/images/generations"),
      endpoint("image.edit", "/v1/images/edits"),
    ],
  };
}
