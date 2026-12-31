import type { BalanceErrand } from "./balance-errand";
import {
  DEFAULT_TOPUP_MINOR, formatMinorUsd, parseNonNegativeUsdMinor, parseTopupMinor,
  shortfallMinor, topupAmountInput, type topupPayFor,
} from "./market-wallet-money";
import type { TopupQuote } from "./wallet-policy-api";
import { isOpenTopup, type TopupStatus } from "./wallet-view";

type Plan = ReturnType<typeof topupPayFor>;
export type TopupDraft = { value: string; request?: number; credited?: number };

export function linkedTopupUnits(amount: string | null) {
  const minor = parseNonNegativeUsdMinor(amount ?? "");
  return minor ? BigInt(minor) * 86_400n : null;
}

export function topupTarget(shortfall: bigint | null, serverAvailable: string | null) {
  return shortfall && serverAvailable !== null ? BigInt(serverAvailable) + shortfall : null;
}

export function remainingTopupMinor(target: bigint, availableUnits: string) {
  return shortfallMinor(String(target - BigInt(availableUnits))) || null;
}

/** Only an explicit goal updates the URL or creates a voucher errand.
 * A visible errand already has a saved target and only supplies the form. */
export function walletTopupNeeds({ goal, availableUnits, fresh, errand }: {
  goal: { target: bigint | null; shortfall: bigint | null };
  availableUnits: string;
  fresh: boolean;
  errand: Pick<BalanceErrand, "requiredUnits"> | null;
}) {
  const target = goal.target ?? topupTarget(goal.shortfall, fresh ? availableUnits : null);
  const goalNeedMinor = target !== null ? remainingTopupMinor(target, availableUnits)
    : goal.shortfall ? shortfallMinor(String(goal.shortfall)) : null;
  const needMinor = goalNeedMinor ?? (errand ? remainingTopupMinor(BigInt(errand.requiredUnits), availableUnits) : null);
  return { target, goalNeedMinor, needMinor };
}

export function voucherTopup(needMinor: number | null, returnPath: string | null, forOrder = true) {
  return { amount: needMinor ? formatMinorUsd(needMinor) : "", keepOrder: forOrder && !!needMinor && !!returnPath };
}

/** Update only the credit still needed. A null path means no history write. */
export function walletAmountPath(url: URL, needMinor: number | null) {
  const amount = needMinor ? topupAmountInput(needMinor) : null;
  if (url.searchParams.get("amount") === amount) return null;
  if (amount) url.searchParams.set("amount", amount);
  else url.searchParams.delete("amount");
  return url.pathname + url.search + url.hash;
}

export function topupProgress(ids: string[], orders: TopupStatus[]) {
  const created = ids.map((id) => orders.find((order) => order.id === id));
  const credited = created.filter((order) => order?.status === "credited").length;
  const waiting = created.some((order) => !order || isOpenTopup(order));
  return { credited, state: waiting ? "waiting" : credited ? "arrived" : "idle" } as const;
}

export function defaultTopupAmount(saved: string, bounds: { min: number; max: number }) {
  return saved && parseTopupMinor(saved, bounds) != null ? saved
    : topupAmountInput(DEFAULT_TOPUP_MINOR >= bounds.min && DEFAULT_TOPUP_MINOR <= bounds.max ? DEFAULT_TOPUP_MINOR : bounds.min);
}

/** A draft belongs to the request and the credits seen when the buyer edited it.
 * Derive the automatic value without writing it to the draft or to storage. */
export function topupFormAmount({ draft, needMinor, plan, request, credited, creating, refreshingBalance }: {
  draft: TopupDraft;
  needMinor: number | null;
  plan: Plan;
  request: number;
  credited: number;
  creating: string | null;
  refreshingBalance?: boolean;
}) {
  if (creating !== null) return creating;
  if (refreshingBalance) return "";
  if (!needMinor || (draft.request === request && draft.credited === credited)) return draft.value;
  return plan ? topupAmountInput(plan.payMinor) : "";
}

export function topupQuoteCoverage(needMinor: number | null, plan: Plan, quote: Pick<TopupQuote, "payMinor" | "creditMinor"> | null) {
  if (!needMinor || !quote) return null;
  const missing = Math.max(0, needMinor - quote.creditMinor);
  const atLimit = missing > 0 && !!plan && !plan.enough && quote.payMinor === plan.payMinor;
  return { missing, atLimit, change: missing > 0 && !!plan && quote.payMinor < plan.payMinor };
}
