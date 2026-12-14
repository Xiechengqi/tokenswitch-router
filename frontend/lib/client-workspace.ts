import type { OnlineLease } from "./online-client-market";
import { DASHBOARD_CLIENTS_PATH } from "./dashboard-nav";

export const workspaceRequested = "router-workspace-requested";

export function workspaceHref(id: string) {
  return DASHBOARD_CLIENTS_PATH + "?" + new URLSearchParams({
    tab: "mine", focusKind: "clientLease", focusId: id, action: "workspace",
  });
}

export function workspaceEntry(id: string) {
  return "/client-market/leases/" + encodeURIComponent(id) + "/open";
}

export function workspaceIntent(search: string) {
  const q = new URLSearchParams(search);
  const id = q.get("focusId");
  return q.get("tab") === "mine" && q.get("focusKind") === "clientLease"
    && q.get("action") === "workspace" && id && id.length <= 256 ? id : null;
}

export function requestWorkspace(id: string) {
  window.history.replaceState(window.history.state, "", workspaceHref(id));
  window.dispatchEvent(new Event(workspaceRequested));
}

export function canEnter(lease: OnlineLease) {
  if (lease.state !== "active" || lease.canOpen === false || lease.cutoffAt != null ||
      lease.releasedAt != null || lease.endedAt != null || !lease.alias) return false;
  try {
    const url = new URL(lease.clientUrl);
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password
      && url.hostname.split(".")[0] === lease.alias.toLowerCase();
  } catch { return false; }
}

export function workspaceWindow(lease: OnlineLease) {
  return { tenant: true, clientId: lease.leaseId, kind: "console" as const, url: lease.clientUrl, title: lease.alias };
}
