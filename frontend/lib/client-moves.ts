import { ApiError } from "./api";
import type { MessageKey } from "./i18n";
import type { OnlineLease } from "./online-client-market";

export type Capability = { workspaceMoveV1: boolean; moveAccounts: number; moveProviders: number; moveShares: number };
export type Move = {
  id: string; oldLeaseId: string; newLeaseId: string; old: string; new: string; backup: boolean;
  state: "holding" | "importing" | "retrying" | "restoring" | "cleanup" | "activating" | "syncing" | "completed" | "cancelled" | "failed";
  error?: string;
  result?: { shares: { old: string; new: string; reauthorize: boolean; pending?: boolean }[]; relogin: number[]; bound: string[]; routes: number; keys: number };
};
export type Moves = { moves: Move[]; clients: Record<string, Capability | null> };
export type Backup = { data: Blob; accounts: number; shares: number; leaseId: string };
export const moveShop = "/client-market/?view=catalog&scope=all";
export const pendingMove = (job: Move) => !["completed", "failed", "cancelled"].includes(job.state);
export const canCancel = (job: Move) => ["holding", "importing", "retrying"].includes(job.state);

export function moveOptions(id: string, leases: OnlineLease[], data: Moves) {
  const { moves, clients } = data;
  const outgoing = moves.find(m => !m.backup && m.oldLeaseId === id && (pendingMove(m) || m.state === "completed"));
  const incoming = moves.find(m => m.newLeaseId === id);
  const target = clients[id];
  const available = leases.filter(l => l.leaseId !== id && l.state === "active" && !l.releasedAt && !l.cutoffAt
    && !moves.some(m => pendingMove(m) && [m.newLeaseId, m.oldLeaseId].includes(l.leaseId)
      || m.state === "completed" && m.oldLeaseId === l.leaseId));
  const sources = available.filter(l => {
    const c = clients[l.leaseId];
    return c?.workspaceMoveV1 && (c.moveAccounts || c.moveProviders);
  });
  const empty = target?.workspaceMoveV1 && !target.moveAccounts && !target.moveProviders && !target.moveShares;
  const upgrade = [leases.find(l => l.leaseId === id), ...available].find(l => l && clients[l.leaseId]?.workspaceMoveV1 === false);
  return { outgoing, incoming, sources: empty ? sources : [], upgrade, empty, offline: available.some(l => clients[l.leaseId] === null) };
}

export function moveError(error: unknown): MessageKey {
  const code = error instanceof ApiError ? (error.status === 413 ? "move_too_large" : error.code) : error;
  switch (code) {
    case "move_live": return "workspace.move.live";
    case "move_too_large": return "workspace.move.large";
    case "move_old_backup": return "workspace.move.legacy";
    case "move_invalid": return "workspace.move.invalid";
    case "move_not_empty": return "workspace.move.notEmpty";
    case "move_upgrade": return "workspace.move.upgrade";
    case "move_offline": return "workspace.move.unreachable";
    case "move_busy": return "workspace.move.busy";
    case "move_ended": return "workspace.move.ended";
    case "move_missing": return "workspace.move.missing";
    case "move_empty": return "workspace.move.empty";
    default: return "workspace.move.failed";
  }
}

const limit = 8 * 1024 * 1024;
const crcTable = Uint32Array.from({ length: 256 }, (_, n) => {
  for (let j = 0; j < 8; j++) n = (n >>> 1) ^ (n & 1 ? 0xedb88320 : 0);
  return n;
});

// Read only the first local entry. No decompression, path extraction or SQLite access.
export async function readBackup(file: Blob, active: string[]): Promise<Backup> {
  const invalid = () => new ApiError(400, "move_invalid", "move_invalid");
  const header = new DataView(await file.slice(0, 30).arrayBuffer());
  if (header.byteLength !== 30 || header.getUint32(0, true) !== 0x04034b50) throw invalid();
  const nameLength = header.getUint16(26, true);
  const start = 30 + nameLength + header.getUint16(28, true);
  const size = header.getUint32(18, true);
  if (!nameLength || start + size > file.size) throw invalid();
  const name = await file.slice(30, 30 + nameLength).text();
  if (name.endsWith("/manifest.json") || name === "manifest.json") throw new ApiError(400, "", "move_old_backup");
  if (name !== "workspace.json" || header.getUint16(6, true) & ~0x800 ||
      header.getUint16(8, true) !== 0 || size !== header.getUint32(22, true)) throw invalid();
  if (size > limit) throw new ApiError(413, "", "move_too_large");
  const data = file.slice(start, start + size, "application/json");
  const bytes = new Uint8Array(await data.arrayBuffer());
  let crc = 0xffffffff;
  for (const byte of bytes) crc = (crc >>> 8) ^ crcTable[(crc ^ byte) & 255];
  if ((~crc >>> 0) !== header.getUint32(14, true)) throw invalid();
  let value;
  try {
    value = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch { throw invalid(); }
  if (value?.version !== 1 || typeof value.leaseId !== "string" || !Array.isArray(value.accounts)
      || !Array.isArray(value.providers?.providers) || !Array.isArray(value.shares)) throw invalid();
  if (active.includes(value.leaseId)) throw new ApiError(409, "", "move_live");
  return { data, accounts: value.accounts.length, shares: value.shares.length, leaseId: value.leaseId };
}
