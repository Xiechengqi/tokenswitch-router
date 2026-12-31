import { AuthError, authFetch, readAuthState } from "@/lib/auth";
import { ApiError, parseJson } from "@/lib/api";
import { FinancialConfirmCancelled } from "@/lib/financial-confirm";
import { sameLoginContext } from "@/lib/password-auth";
import { validTokenReserve, type TokenReserve } from "./market-wallet-money";

export type CommissionTerms = { policyVersion: number; rateBps: number; effectiveAt: string };
export type CommissionPolicy = { version: number; current: CommissionTerms; scheduled: CommissionTerms | null; increaseNoticeDays: number; canEdit: boolean };
export async function getCommissionPolicy(admin = false) {
  return validCommissionPolicy(await parseJson<CommissionPolicy>(await authFetch(admin ? "/v1/admin/market-finance/commission-policy" : "/v1/market-wallet/commission-policy", { cache: "no-store" })));
}
export async function saveCommissionPolicy(version: number, rateBps: number) {
  return validCommissionPolicy(await parseJson<CommissionPolicy>(await authFetch("/v1/admin/market-finance/commission-policy", {
    method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ expectedVersion: version, rateBps }),
  })));
}
function validCommissionPolicy(value: CommissionPolicy) {
  const valid = (terms: CommissionTerms | null | undefined) => !!terms && Number.isSafeInteger(terms.policyVersion) && terms.policyVersion > 0 && Number.isInteger(terms.rateBps) && terms.rateBps >= 0 && terms.rateBps <= 10000 && typeof terms.effectiveAt === "string" && Number.isFinite(Date.parse(terms.effectiveAt));
  if (!value || !Number.isSafeInteger(value.version) || value.version < 1 || typeof value.canEdit !== "boolean" || value.increaseNoticeDays !== 7 || !valid(value.current) || (value.scheduled !== null && !valid(value.scheduled))) throw new Error("Service fee policy unavailable; reload to retry.");
  return value;
}

export type WalletPolicy = {
  version: number;
  maintenanceFeeBps: number;
  transfersEnabled: boolean;
  transfersPaused: boolean;
  transferMaxMinor: number;
  transferDailyMaxMinor: number;
  balanceRefundable: boolean;
  canEdit?: boolean;
};
export type TopupQuote = {
  cnyAmountFen?: number;
  rateMicros?: number;
  rateSourceTimestamp?: number;
  rateFetchedAt?: number;
  id: string;
  creditMinor: number;
  feeBps: number;
  feeMinor: number;
  payMinor: number;
  policyVersion: number;
  channelRevision: number;
  channelSettingsVersion: number;
  expiresAt: string;
};
export type TransferCapacity = {
  transferableUnits: string;
  tokenReserve?: TokenReserve;
  committedUnits: string;
  dailyRemainingUnits: string;
  enabled: boolean;
  verified: boolean;
  blockers: ("disabled" | "paused" | "identity" | "finance_hold")[];
};

/** Validate before amounts or capabilities reach the wallet's render state. */
export function parseTransferCapacity(value: unknown): TransferCapacity {
  const unavailable = () => new Error("Wallet transfer capacity unavailable; reload to retry.");
  if (!value || typeof value !== "object" || Array.isArray(value)) throw unavailable();
  const { transferableUnits, committedUnits, dailyRemainingUnits, enabled, verified, blockers, tokenReserve } = value as Record<string, unknown>;
  if (tokenReserve != null && !validTokenReserve(tokenReserve)) throw unavailable();
  const validUnits = (units: unknown): units is string =>
    typeof units === "string" && /^(?:0|[1-9]\d{0,18})$/.test(units)
    && BigInt(units) <= 9_223_372_036_854_775_807n;
  const validBlocker = (blocker: unknown): blocker is TransferCapacity["blockers"][number] =>
    blocker === "disabled" || blocker === "paused" || blocker === "identity" || blocker === "finance_hold";
  if (!validUnits(transferableUnits) || !validUnits(committedUnits) || !validUnits(dailyRemainingUnits)
    || typeof enabled !== "boolean" || typeof verified !== "boolean"
    || !Array.isArray(blockers) || !blockers.every(validBlocker)
    || enabled !== (blockers.length === 0) || verified !== !blockers.includes("identity")
    || BigInt(transferableUnits) > BigInt(dailyRemainingUnits)) throw unavailable();
  return { transferableUnits, committedUnits, dailyRemainingUnits, enabled, verified, blockers, ...(tokenReserve && { tokenReserve }) };
}

export type TransferQuote = {
  recipientHint?: string;
  firstRecipient?: boolean;
  recentSame: { count: number; latestAt: string } | null;
  id: string;
  senderEmail: string;
  recipientEmail: string;
  amountUnits: string;
  expiresAt: string;
};
export type WalletTransfer = {
  id: string;
  senderEmail: string;
  recipientEmail: string;
  amountUnits: string;
  /** Absent only for a legacy delayed transfer that has not credited yet. */
  journalId: string | null;
  createdAt: string;
  status?: "completed" | "pending" | "cancelled";
  releaseAt?: string | null;
};

export async function getWalletPolicy(admin = false) {
  return parseJson<WalletPolicy>(
    await authFetch(
      admin
        ? "/v1/admin/market-finance/wallet-policy"
        : "/v1/market-wallet/policy",
      { cache: "no-store" },
    ),
  );
}
export async function saveWalletPolicy(policy: WalletPolicy) {
  const {
    version,
    balanceRefundable: _unused,
    canEdit: _canEdit,
    ...fields
  } = policy;
  return parseJson<WalletPolicy>(
    await authFetch("/v1/admin/market-finance/wallet-policy", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ...fields, expectedVersion: version }),
    }),
  );
}
export async function quoteWalletTopup(
  channelId: string,
  amountMinor: number,
  tokenId?: string,
) {
  return parseJson<TopupQuote>(
    await authFetch("/v1/market-wallet/topup-quotes", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        channelId,
        amountMinor,
        ...(tokenId ? { tokenId } : {}),
      }),
    }),
  );
}
export async function getTransferCapacity() {
  return parseTransferCapacity(await parseJson<unknown>(
    await authFetch("/v1/market-wallet/transfer-capacity", {
      cache: "no-store",
    }),
  ));
}
export async function quoteWalletTransfer(
  recipientEmail: string,
  amountMinor: number | null,
  all: boolean,
) {
  return parseJson<TransferQuote>(
    await authFetch("/v1/market-wallet/transfer-quotes", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ recipientEmail, amountMinor, all }),
    }),
  );
}
export async function confirmWalletTransfer(
  quoteId: string,
  idempotencyKey: string,
  signal: AbortSignal,
) {
  try {
    const value = await parseJson<unknown>(await authFetch("/v1/market-wallet/transfers", {
      method: "POST", signal,
      headers: { "Content-Type": "application/json", "Idempotency-Key": idempotencyKey },
      body: JSON.stringify({ quoteId }),
    }));
    return classifyTransferConfirmation({ value });
  } catch (error) {
    return classifyTransferConfirmation({ error });
  }
}

export type TransferResolution = { status: "sent"; transfer: WalletTransfer } | { status: "notSent" };
type Confirmation = Extract<TransferResolution, { status: "sent" }> | { status: "unknown" } | { status: "rejected"; error: unknown };

function isTransfer(value: unknown): value is WalletTransfer {
  const v = value as Partial<WalletTransfer> | null;
  const text = (s: unknown) => typeof s === "string" && !!s.trim();
  return !!v && text(v.id) && text(v.senderEmail) && text(v.recipientEmail)
    && typeof v.amountUnits === "string" && /^[1-9]\d{0,18}$/.test(v.amountUnits)
    && BigInt(v.amountUnits) <= 9_223_372_036_854_775_807n
    && typeof v.createdAt === "string" && Number.isFinite(Date.parse(v.createdAt))
    && ((v.status === "completed" && text(v.journalId))
      || (v.status === "pending" && v.journalId === null && text(v.releaseAt)));
}

/** Only an explicit refusal, a cancelled password or a sign-in problem found
 * before sending proves nothing moved. Anything else must be checked: a sign-in
 * that changes mid-request also discards the reply of a finished transfer. */
export function classifyTransferConfirmation(result: { value: unknown } | { error: unknown }): Confirmation {
  if ("value" in result) {
    return isTransfer(result.value) ? { status: "sent", transfer: result.value } : { status: "unknown" };
  }
  const { error } = result;
  const refused = error instanceof ApiError ? error.status < 500
    : error instanceof AuthError ? error.code !== "password_session_changed"
    : error instanceof FinancialConfirmCancelled;
  return refused ? { status: "rejected", error } : { status: "unknown" };
}

/** The tab keeps only an opaque quote ID. Storage may be blocked. */
export function pendingTransferQuote(actor: string, value?: string | null) {
  const key = `walletTransfer.${actor}`;
  try {
    if (value === undefined) return sessionStorage.getItem(key) || null;
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, value);
  } catch { /* In-memory recovery still works. */ }
  return null;
}

export async function checkWalletTransfer(
  quoteId: string, signal: AbortSignal, manual: boolean,
): Promise<TransferResolution | null> {
  const login = readAuthState();
  const current = () => !signal.aborted && sameLoginContext(login, readAuthState());
  for (const delay of manual ? [0] : [0, 2_000, 5_000]) {
    if (delay) await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, delay);
      signal.addEventListener("abort", () => { clearTimeout(timer); resolve(); }, { once: true });
    });
    if (!current()) return null;
    try {
      const result = await parseJson<TransferResolution>(await authFetch(
        `/v1/market-wallet/transfer-quotes/${encodeURIComponent(quoteId)}/close`,
        { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}",
          signal: AbortSignal.any([signal, AbortSignal.timeout(12_000)]) },
        login,
      ));
      if (!current()) return null;
      if (result?.status === "notSent" || (result?.status === "sent" && isTransfer(result.transfer))) return result;
    } catch {
      if (!current()) return null;
    }
  }
  return null;
}
