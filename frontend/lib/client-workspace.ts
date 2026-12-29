import { onlineRequest, type OnlineLease } from "./online-client-market";
import { DASHBOARD_CLIENTS_PATH } from "./dashboard-nav";

export const workspaceRequested = "router-workspace-requested";
export const workspaceChanged = "router-workspace-changed";

export function recordWorkspaceEvent(id: string, event: "ready" | "provider" | "load_failed" | "connected") {
  void onlineRequest("leases/" + encodeURIComponent(id) + "/onboarding", "POST", { event })
    .then(() => {
      if (event === "provider" || event === "connected") window.dispatchEvent(new Event(workspaceChanged));
    }).catch(() => {});
}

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
  if (lease.state !== "active" || lease.contractStatus === "suspended" || lease.canOpen === false || lease.cutoffAt != null ||
      lease.releasedAt != null || lease.endedAt != null || !lease.alias) return false;
  try {
    const url = new URL(lease.clientUrl);
    return ["https:", "http:"].includes(url.protocol) && !url.username && !url.password
      && url.hostname.split(".")[0] === lease.alias.toLowerCase();
  } catch { return false; }
}

export function workspaceWindow(lease: OnlineLease, add = false) {
  const target = new URL(lease.clientUrl);
  if (add) target.searchParams.set("add", "1");
  return { tenant: true, clientId: lease.leaseId, kind: "console" as const, url: add ? target.href : lease.clientUrl, title: lease.alias, reloadOnOpen: add };
}

export function workspaceStep(lease: OnlineLease, offline: boolean) {
  const setup = lease.setup;
  if (!setup || setup.called || !canEnter(lease) || offline || lease.outage?.startedAt != null ||
      lease.reclaimed || lease.reclaimEffectiveAt != null) return;
  if (!setup.account) return setup.pending ? "pending" : "add";
  return setup.connected ? "test" : "connect";
}
