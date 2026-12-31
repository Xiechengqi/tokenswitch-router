import { WALLET_UPCOMING_HREF } from "./dashboard-nav";
import { safeMarketReturnPath } from "./market-wallet-money";

/** No kind means a named checkout, including previously saved orders. */
export type BalanceErrand = {
  kind?: "balance";
  requiredUnits: string;
  returnPath: string;
  label?: string;
  savedAt: number;
};

export const BALANCE_ERRAND_TTL_MS = 48 * 60 * 60 * 1000;
export const BALANCE_ERRAND_EVENT = "tokenswitch-balance-errand";
const KEY_PREFIX = "tokenswitch.balanceErrand.";

/** A successful empty schedule means zero. An unavailable one leaves the saved target in effect. */
export function errandMissingUnits(requiredUnits: string, availableUnits: string, liveShortfall: string | null | undefined) {
  const saved = BigInt(requiredUnits) - BigInt(availableUnits);
  const live = liveShortfall === undefined ? saved : BigInt(liveShortfall ?? "0");
  const missing = live < saved ? live : saved;
  return String(missing > 0n ? missing : 0n);
}

const key = (actor: string) => KEY_PREFIX + actor;
const validUnits = (value: unknown): value is string => typeof value === "string" && /^[1-9]\d{0,18}$/.test(value);
const validLabel = (value: unknown): value is string =>
  typeof value === "string" && !!value.trim() && value.length <= 120 && !/[\u0000-\u001f\u007f]/.test(value);

function validErrand(value: unknown, now: number): BalanceErrand | null {
  if (!value || typeof value !== "object") return null;
  const item = value as Partial<BalanceErrand>;
  if (item.kind !== undefined && item.kind !== "balance") return null;
  const returnPath = item.kind === "balance" && item.returnPath === WALLET_UPCOMING_HREF
    ? WALLET_UPCOMING_HREF
    : safeMarketReturnPath(typeof item.returnPath === "string" ? item.returnPath : null);
  if (!validUnits(item.requiredUnits) || !returnPath
    || typeof item.savedAt !== "number" || !Number.isFinite(item.savedAt)
    || item.savedAt > now || now - item.savedAt >= BALANCE_ERRAND_TTL_MS) return null;
  const base = { requiredUnits: item.requiredUnits, returnPath, savedAt: item.savedAt };
  if (item.kind === "balance") return { ...base, kind: item.kind };
  return validLabel(item.label) ? { ...base, label: item.label.trim() } : null;
}

function store() {
  return typeof window === "undefined" ? globalThis.localStorage : window.localStorage;
}

function changed() {
  try { if (typeof window !== "undefined") window.dispatchEvent(new Event(BALANCE_ERRAND_EVENT)); } catch { /* storage may be unavailable too */ }
}

export function readBalanceErrand(actor: string, now = Date.now()): BalanceErrand | null {
  if (!actor) return null;
  try {
    const raw = store().getItem(key(actor));
    if (!raw) return null;
    const errand = validErrand(JSON.parse(raw), now);
    if (!errand) store().removeItem(key(actor));
    return errand;
  } catch {
    return null;
  }
}

export function saveBalanceErrand(actor: string, draft: Omit<BalanceErrand, "savedAt">, now = Date.now()): BalanceErrand | null {
  const errand = validErrand({ ...draft, savedAt: now }, now);
  if (!actor || !errand) return null;
  try {
    store().setItem(key(actor), JSON.stringify(errand));
    changed();
    return errand;
  } catch {
    return null;
  }
}

/** `path`: only an errand that leads there; a checkout passes it without the choices the buyer may have changed. */
export function clearBalanceErrand(actor: string, path = "") {
  if (!actor) return;
  try {
    if (path && !readBalanceErrand(actor)?.returnPath.startsWith(path)) return;
    store().removeItem(key(actor));
    changed();
  } catch {
    // Storage is optional; the errand simply expires on its own.
  }
}
