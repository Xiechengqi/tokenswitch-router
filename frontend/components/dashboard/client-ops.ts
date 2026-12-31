import { clientTunnelDisplayUrl } from "@/components/dashboard/share-dashboard-utils";
import type { DashboardClient } from "@/lib/types";

/**
 * Which Client operations the viewer may use, decided from the Router's
 * per-viewer flags. The console has its own button on the card; everything
 * else sits behind the card's "Ops" button, shown only when one is allowed:
 *
 * - owner, not rented: console, terminal, logs, upgrade, restart, subdomain change, shutdown
 * - tenant: console, logs, upgrade and restart (never the terminal on the seller's machine)
 * - the Router owner or an admin: logs; the Router owner of an unrented Client may also remove the registration
 * - owner while the Client is rented out: logs only
 * - everyone else: nothing
 *
 * Nobody shuts down a rented Client. Logs need the Client to collect them
 * and the Router's `canViewLogs`; the log API checks the same roles.
 * Chat is not an operation and stays public on the card.
 */
export type ClientOpsAccess = {
  console: boolean;
  /** Read the Client's process logs (日志). */
  logs: boolean;
  terminal: boolean;
  /** May inspect and start upgrades; the upgrade item may still hide while nothing is to do. */
  upgrade: boolean;
  /** Same rule as upgrade. */
  restart: boolean;
  /** "Change subdomain" (修改子域). */
  changeSubdomain: boolean;
  /** Graceful exit; the Client stays stopped until `tokenswitch-client resume`. */
  shutdown: boolean;
  uninstall: boolean;
  delist: boolean;
};

const NO_OPS: ClientOpsAccess = {
  console: false, logs: false, terminal: false, upgrade: false, restart: false, changeSubdomain: false, shutdown: false, uninstall: false, delist: false,
};

export function clientOpsAccess(client: DashboardClient, canChangeSubdomain: boolean): ClientOpsAccess {
  const tunnel = !!clientTunnelDisplayUrl(client.clientTunnel?.tunnelUrl);
  const rented = !!client.rental;
  // The owner of a rented-out Client hands operations to the tenant, who is
  // the only viewer with the lease's control id.
  const tenant = rented && !!client.rental?.controlId;
  // Logs follow their own Router flag: the owner keeps them while rented out.
  const logs = client.logCollectionEnabled === true && client.canViewLogs === true;
  if (rented && !tenant) return { ...NO_OPS, logs };
  return {
    console: tunnel && client.canOpenClientConsole === true,
    logs,
    terminal: tunnel && !rented && client.canOpenClientTerminal === true,
    upgrade: client.canUpgrade === true,
    restart: client.canRestart === true,
    // The board offers the change from emails and route state; the Router's
    // owner check (the console flag of an unrented Client) has the last word.
    changeSubdomain: !rented && canChangeSubdomain && client.canOpenClientConsole === true,
    shutdown: !rented && client.canShutdown === true && client.canOpenClientConsole === true,
    uninstall: !rented && client.canUninstall === true,
    delist: !rented && client.canDelist === true,
  };
}

export type PolicyClient = { clientId: string; url: string };

export function policyClientForShare(client?: DashboardClient): PolicyClient | undefined {
  if (!client || !clientOpsAccess(client, false).console) return;
  try {
    const url = new URL(clientTunnelDisplayUrl(client.clientTunnel?.tunnelUrl));
    if (url.protocol === "https:" || url.protocol === "http:") {
      return { clientId: client.rental?.controlId || client.installation.id, url: url.href };
    }
  } catch {
    // Older or incomplete tunnel records can still display their published policies.
  }
}
