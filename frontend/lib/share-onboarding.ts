import { DASHBOARD_CLIENTS_PATH } from "./dashboard-nav";
import type { ShareView, ShareRentalOrderStatus } from "./types";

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

export function readConnectIntent(search: string) {
  const q = new URLSearchParams(search);
  const id = q.get("focusId");
  if (q.get("action") !== "connect" || q.get("focusKind") !== "share" || !id || id.length > 256) return null;
  const model = q.get("chatModel");
  const provider = q.get("imageProvider");
  const autoImage = q.get("imageTest") === "auto" && !q.has("rental")
    && provider && provider.length <= 256 && model && /^[a-zA-Z0-9._-]{1,128}$/.test(model)
    && !model.toLowerCase().startsWith("gpt-image-") ? { model, provider } : null;
  return { shareId: id, subscriptionId: q.get("rental") || undefined, ...(autoImage && { autoImage }) };
}

// Older Routers only project owner and direct-grant access.
export function canConnectShare(share: Pick<ShareView, "canConnect" | "canManage" | "canViewSecret">) {
  return share.canConnect ?? !!(share.canManage || share.canViewSecret);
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
