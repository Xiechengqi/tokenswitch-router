import { DASHBOARD_CLIENTS_PATH } from "./dashboard-nav";
import type { ShareProviderModelPolicy, ShareView, ShareRentalOrderStatus } from "./types";

export type RentalReceipt = ShareRentalOrderStatus & { shareId: string };
export const connectRequested = "router-client-share-connect";
export const reminderChanged = "router-share-reminder";
const storageKey = "router.share.onboarding.v1";
const maxAge = 24 * 3600_000;

export function connectHref(shareId: string, subscriptionId?: string) {
  const query = new URLSearchParams({ tab: "mine", focusKind: "share", focusId: shareId, action: "connect" });
  if (subscriptionId) query.set("rental", subscriptionId);
  return DASHBOARD_CLIENTS_PATH + "?" + query;
}

export type ImageTestIntent =
  | { provider: string; model: string; action?: "auto" | "explicit" }
  | { provider: string; transport: "images" | "images-bridge"; action: "generate" | "edit" };

export function allowedChatImageModel(model: string, ...policies: (ShareProviderModelPolicy | undefined)[]) {
  if (!/^[a-zA-Z0-9._-]{1,128}$/.test(model) || /^gpt-image-/i.test(model)) return false;
  return policies.every(policy => {
    if (policy?.mode === "single") return policy.upstreamModel === model;
    const filter = policy?.requestFilter;
    return !filter || filter.models.includes(model) === (filter.mode === "allowlist");
  });
}

export function resolveImageTest(share: ShareView | undefined, intent?: ImageTestIntent) {
  if (!intent || !share || share.bindings?.codex !== intent.provider) return;
  const bound = share.appProviders?.codex?.find(p => p.enabled && p.id === intent.provider);
  const images = bound?.codexImagePolicy;
  if (!images) return;
  if ("transport" in intent) {
    if (images.api !== intent.transport) return;
    return { operation: intent.action === "edit" ? "codex_image_edit" as const : "codex_image_generation" as const };
  }
  const runtime = share.appRuntimes?.codex;
  if (!runtime?.modelProbe || images.chat === "disabled" || (intent.action !== "explicit" && images.chat !== "auto")) return;
  if (!allowedChatImageModel(intent.model, runtime.modelPolicy, bound?.modelPolicy)) return;
  return { model: intent.model, operation: intent.action === "explicit" ? "codex_chat_image" as const : "codex_chat_auto" as const };
}

export function readConnectIntent(search: string) {
  const q = new URLSearchParams(search);
  const id = q.get("focusId");
  if (q.get("action") !== "connect" || q.get("focusKind") !== "share" || !id || id.length > 256) return null;
  const model = q.get("chatModel");
  const provider = q.get("imageProvider");
  const action = q.get("imageTest");
  const transport = q.get("imageTransport");
  let autoImage: ImageTestIntent | undefined;
  if (!q.has("rental") && provider && provider.length <= 256) {
    if ((action === "explicit" || action === "auto") && !transport && model && allowedChatImageModel(model)) {
      autoImage = action === "auto" ? { model, provider } : { model, provider, action };
    } else if ((action === "generate" || action === "edit") && !model &&
      (transport === "images" || transport === "images-bridge")) {
      autoImage = { provider, action, transport };
    }
  }
  return { shareId: id, subscriptionId: q.get("rental") || undefined, ...(autoImage && { autoImage }) };
}

// Older Routers only project owner and direct-grant access.
export function canConnectShare(share: Pick<ShareView, "canConnect" | "canManage" | "canViewSecret">) {
  return share.canConnect ?? !!(share.canManage || share.canViewSecret);
}

// Setup examples interpolate the origin into shell commands. Accept only a
// Share host, including when an OpenAI client already appended /v1.
export function shareSetupOrigin(baseUrl: string) {
  return /^(https:\/\/[a-z0-9.-]+(?::\d+)?)(?:\/v1)?\/?$/i.exec(baseUrl)?.[1];
}

export function activeRental(status: string) {
  return ["active_free", "active_postpaid", "active_prepaid"].includes(status);
}

type Reminder = { subscriptionId: string; shareId: string; created: number };
export function reminders(scope: string): Reminder[] {
  try {
    const data = JSON.parse(sessionStorage.getItem(storageKey) || "null");
    if (!scope || data?.scope !== scope || !Array.isArray(data.items)) return [];
    return data.items
      .filter(
        (item: Reminder) =>
          item &&
          typeof item.subscriptionId === "string" &&
          typeof item.shareId === "string" &&
          item.created > Date.now() - maxAge,
      )
      .slice(-20);
  } catch {
    return [];
  }
}

// Keep only identifiers. Always re-check ownership and activation after navigation.
export function remember(scope: string, receipt: Reminder | RentalReceipt, remove = false) {
  if (!scope) return;
  try {
    const items = reminders(scope).filter((item) => item.subscriptionId !== receipt.subscriptionId);
    if (!remove)
      items.push({ subscriptionId: receipt.subscriptionId, shareId: receipt.shareId, created: Date.now() });
    sessionStorage.setItem(storageKey, JSON.stringify({ scope, items: items.slice(-20) }));
    window.dispatchEvent(new Event(reminderChanged));
  } catch {
    /* Market rentals remain available without session storage. */
  }
}
