import { safeMarketReturnPath } from "./market-wallet-money";

/** What a buyer left checkout to buy balance for. No quote or secret belongs here. */
export type BalanceErrand = {
  requiredUnits: string;
  returnPath: string;
  label: string;
  savedAt: number;
};

export const BALANCE_ERRAND_TTL_MS = 48 * 60 * 60 * 1000;
export const BALANCE_ERRAND_EVENT = "tokenswitch-balance-errand";
const KEY_PREFIX = "tokenswitch.balanceErrand.";

const key = (actor: string) => KEY_PREFIX + actor;
const validUnits = (value: unknown): value is string => typeof value === "string" && /^[1-9]\d{0,18}$/.test(value);
const validLabel = (value: unknown): value is string =>
  typeof value === "string" && !!value.trim() && value.length <= 120 && !/[\u0000-\u001f\u007f]/.test(value);

function validErrand(value: unknown, now: number): BalanceErrand | null {
  if (!value || typeof value !== "object") return null;
  const item = value as Partial<BalanceErrand>;
  const returnPath = safeMarketReturnPath(typeof item.returnPath === "string" ? item.returnPath : null);
  if (!validUnits(item.requiredUnits) || !returnPath || !validLabel(item.label)
    || typeof item.savedAt !== "number" || !Number.isFinite(item.savedAt)
    || item.savedAt > now || now - item.savedAt >= BALANCE_ERRAND_TTL_MS) return null;
  return {
    requiredUnits: item.requiredUnits,
    returnPath,
    label: item.label.trim(),
    savedAt: item.savedAt,
  };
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
